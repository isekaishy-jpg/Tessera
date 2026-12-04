//! Capture independent row ownership and publish one validated inverse before invoking callbacks.

use super::{HistoryError, Step, World};
use crate::column::Owned;
use crate::table::Shape;
use crate::world::Detached;
use crate::world::persist::scene::DeferredEdge;
use crate::{ChangeTick, Entity, InstanceOf, On, Prefab, Uid};
use rustc_hash::FxHashSet;
use std::sync::Arc;

/// Complete earlier state of one live entity. No value borrows the source world.
pub(super) struct Row {
    /// Exact logical identity to revive.
    uid: Uid,
    /// Registry and shared key IDs retained by the step.
    pub(super) shape: Shape,
    /// Owned typed clones in dense signature order.
    dense: Vec<Owned>,
    /// Occupied sparse values and packed tags.
    auxiliary: Vec<(usize, Owned)>,
    /// Name and qualified parent scope.
    name: Option<(Option<Entity>, Arc<str>)>,
    /// Authoritative outgoing topology in registration order.
    edges: Vec<(usize, Entity)>,
    /// External relationship claims belonging to a worker.
    deferred: Vec<DeferredEdge>,
}

impl Row {
    /// Read one coherent row or the state before its creation.
    pub(super) fn capture(w: &World, e: Entity) -> Option<Self> {
        let at = w.live(e)?.location;
        let t = at.table as usize;
        let table = &w.tables.list[t];
        let dense = table
            .shape
            .dense
            .iter()
            .map(|&id| w.tables.values.get(id).column(t).clone_at(at.row as usize))
            .collect();
        let mut auxiliary: Vec<_> = w
            .auxiliary
            .iter()
            .filter_map(|(&id, s)| Some((id, s.capture(e)?)))
            .collect();
        auxiliary.sort_unstable_by_key(|(id, _)| *id);
        Some(Self {
            uid: w.uid(e).unwrap(),
            shape: table.shape.clone(),
            dense,
            auxiliary,
            name: w.names.capture(e),
            edges: w.journal_edges(e),
            deferred: w.external.edges.get(&e).cloned().unwrap_or_default(),
        })
    }

    /// Save current addition times for cells that survive this structural rebuild.
    fn live_additions(&self, w: &World, e: Entity, wanted: &Row) -> Vec<(usize, ChangeTick)> {
        let at = w.live(e).unwrap().location;
        let table = &w.tables.list[at.table as usize];
        self.shape
            .dense
            .iter()
            .zip(&table.columns)
            .filter_map(|(&id, col)| Some((id, col.changes.added.as_ref()?.at(at.row as usize))))
            .chain(self.auxiliary.iter().filter_map(|(id, _)| {
                let storage = &w.auxiliary[id];
                Some((*id, storage.changes().added.as_ref()?.at(storage.row(e)?)))
            }))
            .filter(|(id, _)| wanted.owns(*id))
            .collect()
    }

    /// Exchange the saved values with live cells while preserving their original addition ticks.
    fn exchange(&mut self, w: &mut World, e: Entity) {
        let at = w.live(e).unwrap().location;
        let t = at.table as usize;
        let index = at.row as usize;
        let table = &mut w.tables.list[t];
        table.uniform_spawn = None;
        for ((&id, value), col) in self
            .shape
            .dense
            .iter()
            .zip(&mut self.dense)
            .zip(&mut table.columns)
        {
            w.tables
                .values
                .get_mut(id)
                .column_mut(t)
                .swap_owned(index, value);
            col.changes
                .written
                .set(index, table.entities.len(), w.change_tick);
            col.changes.latest = w.change_tick;
        }
    }

    /// Retain the physical row when only its typed values require replacement.
    fn in_place(&self, prior: &Self) -> bool {
        self.shape == prior.shape
            && self.name == prior.name
            && self.edges == prior.edges
            && self.auxiliary.is_empty()
            && prior.auxiliary.is_empty()
            && self.deferred.is_empty()
            && prior.deferred.is_empty()
    }

    /// The image's value of descriptor `id`, among its dense or auxiliary values.
    pub(super) fn value(&self, id: usize) -> Option<&Owned> {
        if let Ok(pos) = self.shape.dense.binary_search(&id) {
            return Some(&self.dense[pos]);
        }
        let pos = self
            .auxiliary
            .binary_search_by_key(&id, |(key, _)| *key)
            .ok()?;
        Some(&self.auxiliary[pos].1)
    }

    /// The image's value of descriptor `id`, exclusively.
    pub(super) fn value_mut(&mut self, id: usize) -> Option<&mut Owned> {
        if let Ok(pos) = self.shape.dense.binary_search(&id) {
            return Some(&mut self.dense[pos]);
        }
        let pos = self
            .auxiliary
            .binary_search_by_key(&id, |(key, _)| *key)
            .ok()?;
        Some(&mut self.auxiliary[pos].1)
    }

    /// Forget descriptor `id`, as the world forgets a retired runtime record.
    pub(super) fn forget(&mut self, id: usize) {
        if let Ok(pos) = self.shape.dense.binary_search(&id) {
            self.shape.dense.remove(pos);
            self.dense.remove(pos);
        }
        self.auxiliary.retain(|(key, _)| *key != id);
    }

    /// Whether the restored row owns this native or auxiliary cell.
    fn owns(&self, id: usize) -> bool {
        self.shape.dense.binary_search(&id).is_ok()
            || self
                .auxiliary
                .binary_search_by_key(&id, |(key, _)| *key)
                .is_ok()
    }
}

/// A value-only step is its own inverse storage. Every world-side condition is checked
/// before swapping so a mixed structural edit can still use full row snapshots.
pub(super) fn can_swap(w: &World, step: &Step) -> bool {
    w.hooks.is_empty()
        && w.observers.is_empty()
        && step.rows.iter().all(|(e, earlier)| {
            let Some(row) = earlier else { return false };
            let Some(live) = w.live(*e) else { return false };
            w.uid(*e) == Some(row.uid)
                && w.tables.list[live.location.table as usize].shape == row.shape
                && row.auxiliary.is_empty()
                && w.auxiliary.values().all(|s| s.row(*e).is_none())
                && row.deferred.is_empty()
                && !w.external.edges.contains_key(e)
                && w.names.capture(*e) == row.name
                && w.journal_edges(*e) == row.edges
        })
}

/// Exchange dense values directly with their owned boxes. Addition times and row order survive.
pub(super) fn swap(w: &mut World, step: &mut Step) {
    for (e, image) in &mut step.rows {
        image.as_mut().unwrap().exchange(w, *e);
    }
}

/// Check identities, references and sibling names against the prospective world.
pub(super) fn validate(w: &World, step: &Step) -> Result<(), HistoryError> {
    let alive = |e| {
        step.indices
            .get(&e)
            .map_or_else(|| w.contains(e), |&i| step.rows[i].1.is_some())
    };
    let targets = |kind, source| {
        if let Some(&i) = step.indices.get(&source) {
            step.rows[i]
                .1
                .iter()
                .flat_map(|r| &r.edges)
                .filter_map(|&(k, target)| (k == kind).then_some(target))
                .collect()
        } else {
            w.journal_targets(kind, source)
        }
    };
    let mut checked = FxHashSet::default();
    let mut path = FxHashSet::default();
    let prefab_key = w.registry.find::<Prefab>().map(|id| id.index as usize);
    let instance_kind = w.journal_instance_kind();
    let is_prefab = |e| {
        step.indices.get(&e).map_or_else(
            || w.get::<Prefab>(e).is_some(),
            |&i| {
                step.rows[i]
                    .1
                    .as_ref()
                    .is_some_and(|r| prefab_key.is_some_and(|k| r.owns(k)))
            },
        )
    };
    for (e, row) in &step.rows {
        if let Some(row) = row {
            if w.resolve(row.uid).is_some_and(|current| current != *e)
                || w.uid(*e).is_some_and(|uid| uid != row.uid)
            {
                return Err(HistoryError("an edit UID belongs to another entity"));
            }
            if !w.contains(*e) && !w.journal.as_ref().unwrap().dead.contains(e) {
                return Err(HistoryError("edit no longer owns the original dead slot"));
            }
            if row.edges.iter().any(|&(_, target)| !alive(target)) {
                return Err(HistoryError("a relationship endpoint no longer exists"));
            }
            if let Some(kind) = instance_kind
                && !is_prefab(*e)
                && w.get::<Prefab>(*e).is_some()
                && w.related_to::<InstanceOf>(*e)
                    .iter()
                    .any(|s| targets(kind, s).contains(e))
            {
                return Err(HistoryError(
                    "a live instance still needs the prefab definition",
                ));
            }
            for &(kind, target) in &row.edges {
                if Some(kind) == instance_kind && !is_prefab(target) {
                    return Err(HistoryError(
                        "restored instance requires a prefab definition",
                    ));
                }
                let (symmetric, acyclic) = w.journal_policy(kind);
                if symmetric && !targets(kind, target).contains(e) {
                    return Err(HistoryError(
                        "a later edit changed the reciprocal relationship",
                    ));
                }
                if acyclic {
                    path.clear();
                    let mut next = Some(*e);
                    while let Some(owner) = next {
                        if checked.contains(&(kind, owner)) {
                            break;
                        }
                        if !path.insert(owner) {
                            return Err(HistoryError("restored relationship would create a cycle"));
                        }
                        next = targets(kind, owner).first().copied();
                    }
                    checked.extend(path.iter().map(|&owner| (kind, owner)));
                }
            }
            for (kind, source) in w.journal_edges(*e) {
                if w.journal_policy(kind).0
                    && !row.edges.contains(&(kind, source))
                    && targets(kind, source).contains(e)
                {
                    return Err(HistoryError(
                        "a later reciprocal relationship depends on the edited entity",
                    ));
                }
            }
            if let Some((parent, name)) = &row.name
                && w.names
                    .in_scope(*parent, name)
                    .is_some_and(|other| other != *e && !step.indices.contains_key(&other))
            {
                return Err(HistoryError("restored name conflicts with a sibling"));
            }
        } else if w.contains(*e)
            && w.unrecorded_incoming(*e, |source| step.indices.contains_key(&source))
        {
            return Err(HistoryError(
                "a later relationship still depends on the edited entity",
            ));
        }
    }
    Ok(())
}

/// Replaced or removed values are retained until both the data and the undo stacks are coherent.
pub(super) struct Notices {
    /// Removed and replaced boxed values with their final event kind.
    old: Vec<(Entity, usize, On, Option<Owned>)>,
    /// Newly introduced component memberships.
    added: Vec<(Entity, usize)>,
}

impl Notices {
    /// Publish deterministic membership notifications after rebuilding all topology.
    pub(super) fn publish(self, w: &mut World) {
        let mut batch = Default::default();
        for (e, id, event, old) in self.old {
            if event == On::Remove
                && let Some(log) = w.removed.get_mut(&id)
            {
                log.push(e);
            }
            w.observers.stage(&mut batch, id, event, e);
            if let (Some(value), Some(hook)) = (old, w.hooks.get(&id)) {
                hook(e, value.as_ref());
            }
        }
        for (e, id) in self.added {
            w.observers.stage(&mut batch, id, On::Add, e);
        }
        w.dispatch(batch);
    }
}

/// Detach the old rows, restore exact slots and values, then reindex only changed sources.
pub(super) fn apply(w: &mut World, step: Step, inverse: &Step, toggles: Vec<Detached>) -> Notices {
    let mut notices = Notices {
        old: Vec::new(),
        added: Vec::new(),
    };
    let mut structural = false;
    let mut additions = Vec::with_capacity(step.rows.len());
    for ((e, wanted), (_, old)) in step.rows.iter().zip(&inverse.rows) {
        let mut saved = Vec::new();
        if let Some(old) = old
            && !wanted.as_ref().is_some_and(|r| r.in_place(old))
        {
            if let Some(wanted) = wanted {
                saved = old.live_additions(w, *e, wanted);
            }
            w.journal_index(*e, &old.edges, false);
        }
        additions.push(saved);
    }
    for (((e, wanted), (_, prior)), mut removed) in step.rows.iter().zip(&inverse.rows).zip(toggles)
    {
        if wanted
            .as_ref()
            .zip(prior.as_ref())
            .is_some_and(|(r, p)| r.in_place(p))
        {
            continue;
        }
        structural = true;
        let Some(at) = w.live(*e).map(|s| s.location) else {
            continue;
        };
        w.detach_auxiliary(*e, &mut removed);
        let hooks = &w.hooks;
        let swapped = w
            .tables
            .detach(at, |id| hooks.contains_key(&id), &mut removed);
        w.repair(swapped, at);
        removed.sort_unstable_by_key(|(id, _)| *id);
        for (id, old) in removed {
            let event = if wanted.as_ref().is_some_and(|r| r.owns(id)) {
                On::Set
            } else {
                On::Remove
            };
            notices.old.push((*e, id, event, old));
        }
        w.retire(*e);
        if wanted.is_none() {
            w.release_entity(*e);
            w.tables.counters.despawns += 1;
        }
    }
    let mut topology = Vec::new();
    for (((e, row), (_, prior)), stamps) in step.rows.into_iter().zip(&inverse.rows).zip(additions)
    {
        let Some(mut row) = row else { continue };
        if prior.as_ref().is_some_and(|p| row.in_place(p)) {
            row.exchange(w, e);
            for (id, value) in row.shape.dense.into_iter().zip(row.dense) {
                notices.old.push((e, id, On::Set, Some(value)));
            }
            continue;
        }
        let now = w.change_tick;
        let added = |id| {
            stamps
                .iter()
                .find(|(k, _)| *k == id)
                .map_or(now, |(_, tick)| *tick)
        };
        let table = w.tables.resolve(row.shape.clone(), w.change_tick);
        let t = table as usize;
        let len = w.tables.list[t].entities.len();
        for (index, (id, value)) in row.shape.dense.into_iter().zip(row.dense).enumerate() {
            w.tables.values.get_mut(id).column_mut(t).push_owned(value);
            w.tables.list[t].columns[index].changes.push(
                len,
                w.change_tick,
                added(id),
                w.change_tick,
            );
            if !prior.as_ref().is_some_and(|r| r.owns(id)) {
                notices.added.push((e, id));
            }
        }
        w.tables.list[t].uniform_spawn = None;
        if prior.is_none() {
            w.tables.counters.spawns += 1;
        }
        w.journal.as_mut().unwrap().dead.remove(&e);
        w.activate_uid(e, table, row.uid);
        for (id, value) in row.auxiliary {
            w.auxiliary
                .get_mut(&id)
                .unwrap()
                .restore(e, value, w.change_tick, added(id));
            if !prior.as_ref().is_some_and(|r| r.owns(id)) {
                notices.added.push((e, id));
            }
        }
        if let Some((scope, name)) = row.name {
            w.names.assign(e, scope, name);
        }
        for edge in row.deferred {
            w.external.defer(edge);
        }
        topology.push((e, row.edges));
    }
    for (e, edges) in topology {
        w.journal_index(e, &edges, true);
    }
    if structural {
        w.graph.compact();
    }
    notices
}
