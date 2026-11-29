//! Validate relationships at section boundaries and transfer complete reverse lists.
use crate::reflect::{Result, error};
use crate::{Entity, World};
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::TypeId;

impl World {
    /// Clear reverse buckets only when every incident edge is contained by the selected tables.
    /// Counting authoritative exclusive columns also proves that no selected source points out.
    pub(in crate::world) fn detach_closed_graph(&mut self, tables: &[u32]) -> bool {
        if self.graph.is_empty() {
            return true;
        }
        if self
            .graph
            .kinds
            .iter()
            .any(|kind| kind.ops.prefab || !kind.ops.exclusive)
        {
            return false;
        }
        let mut selected = vec![false; self.tables.list.len()];
        for &table in tables {
            selected[table as usize] = true;
        }
        let mut occupied = Vec::new();
        for (index, kind) in self.graph.kinds.iter().enumerate() {
            let mut outgoing = 0;
            let mut internal = 0;
            for &table in tables {
                let table = &self.tables.list[table as usize];
                if table.position(kind.forward).is_some() {
                    outgoing += table.entities.len();
                }
                for &target in &table.entities {
                    let incoming = kind.incoming.get(true, target);
                    if incoming.is_empty() {
                        continue;
                    }
                    if incoming.iter().any(|&source| {
                        !self
                            .live(source)
                            .is_some_and(|at| selected[at.location.table as usize])
                    }) {
                        return false;
                    }
                    internal += incoming.len();
                    occupied.push((index, target));
                }
            }
            if internal != outgoing {
                return false;
            }
        }
        for (index, target) in occupied {
            self.graph.kinds[index].incoming.take(true, target);
        }
        self.graph.compact();
        true
    }

    /// Newly selected rows have unique destination handles. Only roots and external scopes can
    /// already contain a sibling with the same name.
    pub(in crate::world) fn check_merge_graph(
        &self,
        dest: &World,
        map: &dyn Fn(Entity) -> Result<Entity>,
    ) -> Result<()> {
        for (name, codec) in &self.reflection.relations {
            if dest
                .reflection
                .relations
                .get(name)
                .is_some_and(|other| other.ty != codec.ty)
            {
                return Err(error("conflicting relation registration"));
            }
        }
        let mut names = FxHashSet::default();
        for (_, parent, name) in self.names.entries() {
            let parent = parent.map(map).transpose()?;
            if dest.names.in_scope(parent, name).is_some() || !names.insert((parent, name.as_ref()))
            {
                return Err(error(format!("duplicate scoped name {name}")));
            }
        }
        let mut partners = FxHashMap::default();
        let mut parents = FxHashMap::default();
        let mut prototypes = FxHashMap::default();
        for edge in self.external.edges.values().flatten() {
            let target = map(edge.target)?;
            let local_target = self.resolve(self.external.uids[&edge.target]);
            if edge.codec.exclusive_pair() {
                edge.codec.check_external(self, edge.source, local_target)?;
                let source = map(edge.source)?;
                for (owner, partner) in [(source, target), (target, source)] {
                    if partners
                        .insert((edge.codec.ty, owner), partner)
                        .is_some_and(|previous| previous != partner)
                    {
                        return Err(error("conflicting deferred symmetric partners"));
                    }
                }
            }
            if let Some(local) = local_target {
                edge.codec.check_external(self, local, Some(edge.source))?;
                if edge.codec.ty == TypeId::of::<super::ChildOf>() {
                    parents.insert(edge.source, local);
                }
                if edge.codec.ty == TypeId::of::<super::InstanceOf>() {
                    prototypes.insert(edge.source, local);
                }
            } else {
                edge.codec.check_external(dest, target, None)?;
            }
        }
        self.validate_joined_tree::<super::ChildOf>(&parents)?;
        self.validate_joined_tree::<super::InstanceOf>(&prototypes)?;
        Ok(())
    }

    /// A path can alternate between live and formerly external edges loaded from different files.
    fn validate_joined_tree<R: super::Relation>(
        &self,
        pending: &FxHashMap<Entity, Entity>,
    ) -> Result<()> {
        let mut visited = FxHashMap::default();
        for &root in pending.keys() {
            let mut cursor = root;
            loop {
                if let Some(previous) = visited.get(&cursor) {
                    if *previous == root {
                        return Err(error("cyclic relationship across scene files"));
                    }
                    break;
                }
                visited.insert(cursor, root);
                let Some(next) = pending
                    .get(&cursor)
                    .copied()
                    .or_else(|| self.target::<R>(cursor))
                else {
                    break;
                };
                cursor = next;
            }
        }
        Ok(())
    }

    /// Transfer all derived graph state after final destination rows and components exist.
    pub(in crate::world) fn publish_merge_graph(
        &mut self,
        dest: &mut World,
        owners: &[Entity],
        map: &dyn Fn(Entity) -> Entity,
        notices: &mut super::Notices,
    ) {
        for (name, codec) in &self.reflection.relations {
            dest.reflection
                .relations
                .entry(name.clone())
                .or_insert(*codec);
        }
        for kind in &mut self.graph.kinds {
            let key = (kind.ops.install)(dest);
            if kind.ops.prefab {
                continue;
            }
            let target_index = &mut dest.graph.kinds[key].incoming;
            for &e in owners {
                if kind.incoming.get(kind.ops.exclusive, e).is_empty() {
                    continue;
                }
                let mut sources = kind.incoming.take(kind.ops.exclusive, e);
                for s in &mut sources {
                    *s = map(*s);
                }
                target_index.adopt(kind.ops.exclusive, map(e), sources);
            }
        }
        for edge in self.external.edges.values().flatten() {
            if self.contains(edge.source) {
                (edge.codec.publish_external)(dest, map(edge.source), map(edge.target), notices);
            }
        }
        for (e, parent, name) in self.names.entries() {
            dest.names.assign(map(e), parent.map(map), name.clone());
        }
        if !self.graph.is_empty() || !self.external.edges.is_empty() {
            dest.graph.compact();
        }
    }
}
