//! Preflight names and cut edges at the boundary of a two-world move.
use super::{Cleanup, Entity, Notices, StorageError, World};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{collections::HashMap, sync::Arc};

/// Directed edge qualified by the source world's relation registration order.
type Edge = (usize, Entity, Entity);

/// Graph effects of a validated batch; handles here refer to the original world.
#[derive(Default)]
pub(in crate::world) struct GraphMove {
    /// Edges originating on selected entities, including internal pairs.
    outgoing: Vec<Edge>,
    /// Edges lost by sources which stay behind.
    incoming: Vec<Edge>,
    /// Names and surviving parent scopes in the destination.
    names: Vec<(Entity, Option<Entity>, Arc<str>)>,
    /// Fallible toggle snapshots for owned sources that will be retired in the origin.
    toggles: FxHashMap<Entity, crate::world::Detached>,
    /// Persistence registrations for relation kinds with internal moved edges.
    schemas: FxHashSet<&'static str>,
}

impl GraphMove {
    /// Validate prospective root names before any world or registry changes.
    pub(in crate::world) fn prepare(
        w: &World,
        dest: &World,
        entities: &[Entity],
    ) -> Result<Self, StorageError> {
        let mut plan = Self::default();
        if w.graph.is_empty() && w.names.is_empty() && w.external.edges.is_empty() {
            return Ok(plan);
        }
        let mut selected = FxHashSet::default();
        for &e in entities {
            if !selected.insert(e) {
                return Err(StorageError::DuplicateEntity(e));
            }
        }
        let mut scoped_names = FxHashSet::default();
        let mut targets = Vec::new();
        for &e in entities {
            if !w.contains(e) {
                return Err(StorageError::MissingEntity(e));
            }
            if let Some(edges) = w.external.edges.get(&e) {
                for edge in edges {
                    let name = edge.codec.name;
                    if w.reflection.relations.contains_key(name)
                        && plan.schemas.insert(name)
                        && dest
                            .reflection
                            .relations
                            .get(name)
                            .is_some_and(|codec| codec.ty != edge.codec.ty)
                    {
                        return Err(StorageError::Reflection(crate::reflect::error(
                            "conflicting deferred relation registration",
                        )));
                    }
                }
            }
            if let Some(name) = w.name(e) {
                let parent = w
                    .names
                    .scope(e)
                    .filter(|p| selected.contains(p) || w.external.uids.contains_key(p));
                let scope_uid = parent.and_then(|p| w.saved_uid(p));
                let occupied = match scope_uid {
                    None => dest.names.in_scope(None, name).is_some(),
                    Some(uid) => dest
                        .resolve(uid)
                        .into_iter()
                        .chain(dest.external.canonical(uid))
                        .any(|p| dest.names.in_scope(Some(p), name).is_some()),
                };
                if occupied || !scoped_names.insert((scope_uid, name)) {
                    return Err(StorageError::DuplicateName(name.to_owned()));
                }
                // Keep staged edges in their token scope until merge resolves them.
                let stored_scope = parent.map(|p| {
                    w.external
                        .uids
                        .get(&p)
                        .and_then(|&uid| dest.external.canonical(uid))
                        .unwrap_or(p)
                });
                plan.names.push((e, stored_scope, Arc::from(name)));
            }
            for (k, kind) in w.graph.kinds.iter().enumerate() {
                targets.clear();
                (kind.ops.outgoing)(w, e, &mut targets);
                plan.outgoing.extend(targets.iter().map(|&t| (k, e, t)));
                plan.incoming.extend(
                    w.incoming(Some(k), e)
                        .iter()
                        .filter(|s| !selected.contains(s))
                        .map(|s| (k, s, e)),
                );
            }
        }
        for &(k, _, target) in &plan.outgoing {
            let name = w.graph.kinds[k].ops.name;
            if selected.contains(&target)
                && let Some(codec) = w.reflection.relations.get(name)
                && codec.ty == w.graph.kinds[k].ops.ty
                && plan.schemas.insert(name)
                && dest
                    .reflection
                    .relations
                    .get(name)
                    .is_some_and(|d| d.ty != codec.ty)
            {
                return Err(StorageError::Reflection(crate::reflect::error(
                    "conflicting relationship registration",
                )));
            }
        }
        let owned = plan.incoming.iter().filter_map(|&(k, s, _)| {
            (w.graph.kinds[k].ops.cleanup == Cleanup::DespawnSource).then_some(s)
        });
        plan.toggles = w.graph_toggles(owned, |e| !selected.contains(&e));
        Ok(plan)
    }

    /// Boundary sources still resolve their original targets before the transfer retires slots.
    pub(in crate::world) fn edit_owners<'a>(
        &'a self,
        moving: &'a [Entity],
    ) -> impl Iterator<Item = Entity> + 'a {
        let incoming = self.incoming.iter().map(|&(_, source, _)| source);
        incoming.chain(moving.iter().copied())
    }

    /// Both row batches are committed; restore each derived index before callbacks.
    pub(in crate::world) fn publish(
        self,
        w: &mut World,
        dest: &mut World,
        map: &HashMap<Entity, Entity>,
        remap_components: impl FnOnce(&mut World),
    ) {
        if self.outgoing.is_empty()
            && self.incoming.is_empty()
            && self.names.is_empty()
            && self.schemas.is_empty()
        {
            remap_components(dest);
            return;
        }
        let mut left = Notices::default();
        let mut right = Notices::default();
        for name in self.schemas {
            dest.reflection
                .relations
                .entry(name.to_owned())
                .or_insert(w.reflection.relations[name]);
        }
        for (k, s, t) in self.outgoing {
            let kind = &mut w.graph.kinds[k];
            let ops = kind.ops;
            if !ops.prefab {
                kind.incoming.remove(ops.exclusive, t, s);
            }
            let moved = map[&s];
            if let Some(&target) = map.get(&t) {
                let key = (ops.install)(dest);
                if !ops.prefab {
                    dest.graph.kinds[key]
                        .incoming
                        .insert(ops.exclusive, target, moved);
                }
            } else {
                (ops.strip)(dest, moved, t, &mut right);
            }
        }
        for (e, parent, name) in self.names {
            dest.names.assign(
                map[&e],
                parent.map(|p| map.get(&p).copied().unwrap_or(p)),
                name,
            );
        }
        let mut owned = Vec::new();
        for (k, s, t) in self.incoming {
            let ops = w.graph.kinds[k].ops;
            (ops.unlink)(w, k, s, t, &mut left);
            if ops.cleanup == Cleanup::DespawnSource {
                owned.push(s);
            }
        }
        let retired = w.retire_graph(owned, self.toggles);
        remap_components(dest);
        retired.publish(w);
        left.publish(w);
        right.publish(dest);
        w.flush_observers();
        dest.flush_observers();
    }
}

impl World {
    /// Copy only authoritative links; the clone builds independent reverse directories.
    pub(in crate::world) fn copy_graph(&self, copy: &mut Self) {
        let id = copy.id;
        let map = |e: Entity| {
            if e.world == self.id {
                Entity { world: id, ..e }
            } else {
                e
            }
        };
        copy.names = self.names.snapshot(map);
        let mut targets = Vec::new();
        for kind in &self.graph.kinds {
            let ops = kind.ops;
            let k = (ops.install)(copy);
            if ops.prefab {
                continue;
            }
            for table in &self.tables.list {
                for &source in &table.entities {
                    targets.clear();
                    (ops.outgoing)(self, source, &mut targets);
                    for &target in &targets {
                        copy.graph.kinds[k].incoming.insert(
                            ops.exclusive,
                            map(target),
                            map(source),
                        );
                    }
                }
            }
        }
    }
}
