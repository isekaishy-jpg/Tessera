//! Stage authoritative edges and names, then rebuild the world's derived indices.

use super::frame::{Cursor, blob, count};
use super::scene::DeferredEdge;
use crate::reflect::{Result, error};
use crate::world::relation::{NAME_SEPARATOR, Notices};
use crate::{ChildOf, Cleanup, Disabled, Entity, InstanceOf, Prefab, Relation, Uid, World};
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::TypeId;
use std::collections::BTreeMap;

/// Relation flag: a source has at most one target.
const EXCLUSIVE_FLAG: u8 = 1;

/// Relation flag: every edge has a matching reverse edge.
const SYMMETRIC_FLAG: u8 = 2;

/// Relation flag: a source despawns when its target retires.
const CASCADE_FLAG: u8 = 4;

/// Entity metadata flag: the row carries `Disabled`.
const DISABLED_FLAG: u8 = 1;

/// Entity metadata flag: the row carries `Prefab`.
const PREFAB_FLAG: u8 = 2;

/// The flag bit when `set`, else no bits.
fn flag(set: bool, bit: u8) -> u8 {
    if set { bit } else { 0 }
}

/// Source and target ordinals in the saved entity directory.
type Edges = Vec<(u32, u32)>;

/// Enumerate only the marker's live edges in stable directory order.
type Gather = fn(&World, &[(Uid, Entity)]) -> Vec<(u32, Entity)>;

/// Install a set of already validated edges on newly created rows.
type Publish = fn(&mut World, &[Entity], &[(u32, u32)], &mut Notices);

/// Add the forward component of new exclusive sources to their prospective tables. The closure
/// gives a target ordinal's final UID, or `None` for an edge that stays deferred.
type Fold = fn(&mut World, &mut [u32], &[(u32, u32)], &dyn Fn(&World, u32) -> Option<Uid>);

/// Write folded edges in place on new rows, in the tables [`Fold`] prepared.
type Import = fn(&mut World, &[Entity], &[u32], &[(u32, u32)], &mut Notices);

/// The built-in hierarchies write their edges into new rows without migrating them.
#[derive(Clone, Copy)]
struct InPlace {
    /// Table preparation before any row is spawned.
    fold: Fold,
    /// Edge publication on the spawned rows.
    import: Import,
}

/// Local typed operations and the policies affecting wire compatibility.
#[derive(Clone, Copy)]
pub(in crate::world) struct RelationCodec {
    /// Stable name used to carry deferred registrations between workers.
    pub(in crate::world) name: &'static str,
    /// Local marker, used to recognize the two built-in graphs.
    pub(in crate::world) ty: TypeId,
    /// Bits for exclusive, symmetric and cascade-on-target-removal.
    flags: u8,
    /// Typed endpoint discovery.
    gather: Gather,
    /// Typed forward and reverse construction.
    publish: Publish,
    /// In-place construction for the built-in hierarchies; `None` publishes through `publish`.
    in_place: Option<InPlace>,
    /// Reject an external endpoint that the relation cannot accept in a live world.
    validate_target: fn(&World, Entity, Option<Entity>) -> Result<()>,
    /// Publish one deferred edge unless another selection has supplied the same edge.
    pub(in crate::world) publish_external: fn(&mut World, Entity, Entity, &mut Notices),
}

impl RelationCodec {
    /// Both endpoints own a forward component for a symmetric relation.
    pub(in crate::world) fn symmetric(self) -> bool {
        self.flags & SYMMETRIC_FLAG != 0
    }

    /// A source has at most one target.
    fn exclusive(self) -> bool {
        self.flags & EXCLUSIVE_FLAG != 0
    }

    /// A symmetric exclusive edge reserves both of its endpoints.
    pub(in crate::world) fn exclusive_pair(self) -> bool {
        self.exclusive() && self.symmetric()
    }

    /// Validate a previously deferred endpoint in its final world.
    pub(in crate::world) fn check_external(
        &self,
        world: &World,
        target: Entity,
        partner: Option<Entity>,
    ) -> Result<()> {
        (self.validate_target)(world, target, partner)
    }

    /// Erase a concrete marker after recording its persistence policy.
    fn of<R: Relation>() -> Self {
        let flags = flag(R::EXCLUSIVE, EXCLUSIVE_FLAG)
            | flag(R::SYMMETRIC, SYMMETRIC_FLAG)
            | flag(R::CLEANUP == Cleanup::DespawnSource, CASCADE_FLAG);
        Self {
            name: R::stable_name(),
            ty: TypeId::of::<R>(),
            flags,
            publish: World::import_edges::<R>,
            in_place: None,
            publish_external: |w, source, target, notices| {
                if !w.targets::<R>(source).any(|e| e == target) {
                    w.import_edges::<R>(&[source, target], &[(0, 1)], notices);
                }
            },
            validate_target: |w, entity, partner| {
                if TypeId::of::<R>() == TypeId::of::<InstanceOf>()
                    && w.get::<Prefab>(entity).is_none()
                {
                    return Err(error("external instance target is not a prefab"));
                }
                if R::SYMMETRIC
                    && R::EXCLUSIVE
                    && w.target::<R>(entity).is_some_and(|e| Some(e) != partner)
                {
                    return Err(error("external symmetric target already has a partner"));
                }
                Ok(())
            },
            gather: |w, rows| {
                let mut edges = Vec::new();
                for (source, &(_, e)) in rows.iter().enumerate() {
                    for target in w.targets::<R>(e) {
                        edges.push((source as u32, target));
                    }
                }
                edges
            },
        }
    }

    /// A built-in exclusive hierarchy, published in place on new rows.
    fn built_in<R: Relation>() -> Self {
        Self {
            in_place: Some(InPlace {
                fold: World::fold_spawned::<R>,
                import: World::import_spawned::<R>,
            }),
            ..Self::of::<R>()
        }
    }
}

/// Built-in hierarchies are always part of a world file.
fn builtins() -> [(&'static str, RelationCodec); 2] {
    [
        (ChildOf::stable_name(), RelationCodec::built_in::<ChildOf>()),
        (
            InstanceOf::stable_name(),
            RelationCodec::built_in::<InstanceOf>(),
        ),
    ]
}

/// An owner and its optional saved metadata.
struct Meta<'a> {
    /// Owner in the entity directory.
    row: usize,
    /// Presence of ordinary disabled and prefab markers.
    flags: u8,
    /// Scoped segment, never a slash-separated path.
    name: &'a str,
    /// Parent ordinal, including an external parent held privately by a worker.
    scope: Option<u32>,
}

/// All graph state fully checked before any live rows change.
pub(super) struct SceneGraph<'a> {
    /// Entity marker and name declarations.
    meta: Vec<Meta<'a>>,
    /// Endpoint columns with resolved callbacks.
    edges: Vec<(RelationCodec, Edges)>,
}

impl World {
    /// Include this relation in saves and accept its policy on load.
    pub fn persist_relation<R: Relation>(&mut self) -> Result<()> {
        let name = R::stable_name();
        if name.is_empty() {
            return Err(error("empty relation name"));
        }
        let codec = RelationCodec::of::<R>();
        if let Some((_, builtin)) = builtins().into_iter().find(|&(n, _)| n == name) {
            return if builtin.ty == codec.ty {
                Ok(())
            } else {
                Err(error("reserved relation name"))
            };
        }
        let registered = self
            .reflection
            .relations
            .entry(name.to_owned())
            .or_insert(codec);
        if registered.ty != codec.ty {
            return Err(error("duplicate relation name"));
        }
        Ok(())
    }

    /// Save names and marker bits separately from derived graph columns.
    pub(super) fn save_graph(
        &self,
        rows: &[(Uid, Entity)],
        bytes: &mut Vec<u8>,
        selection: bool,
        external: &mut BTreeMap<Uid, Entity>,
    ) -> Result<()> {
        let mut graph = SceneGraph {
            meta: Vec::new(),
            edges: Vec::new(),
        };
        if !self.names.is_empty()
            || self.registry.find::<Prefab>().is_some()
            || self.registry.find::<Disabled>().is_some()
        {
            for (i, &(_, e)) in rows.iter().enumerate() {
                let flags = flag(self.get::<Disabled>(e).is_some(), DISABLED_FLAG)
                    | flag(self.get::<Prefab>(e).is_some(), PREFAB_FLAG);
                let name = self.name(e).unwrap_or("");
                if flags != 0 || !name.is_empty() {
                    graph.meta.push(Meta {
                        row: i,
                        flags,
                        name,
                        scope: None,
                    });
                }
            }
        }
        if self.graph.is_empty() && self.external.edges.is_empty() {
            return graph.encode(bytes, rows.len(), external.len());
        }
        let mut ordinals: FxHashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, &(_, e))| (e, i as u32))
            .collect();
        let mut kinds: Vec<_> = builtins()
            .into_iter()
            .chain(
                self.reflection
                    .relations
                    .iter()
                    .map(|(name, &codec)| (name.as_str(), codec)),
            )
            .collect();
        kinds.sort_unstable_by_key(|&(name, _)| name);
        let mut collected = Vec::new();
        for (_, codec) in kinds {
            let mut edges = (codec.gather)(self, rows);
            for edge in self.external.edges.values().flatten() {
                if edge.codec.ty == codec.ty
                    && let Some(&i) = ordinals.get(&edge.source)
                {
                    edges.push((i, edge.target));
                }
            }
            for (_, target) in &mut edges {
                if !ordinals.contains_key(target) {
                    let uid = self
                        .saved_uid(*target)
                        .ok_or_else(|| error("missing graph endpoint"))?;
                    if let Some(actual) = self.resolve(uid) {
                        *target = actual;
                    }
                    if ordinals.contains_key(target) {
                        continue;
                    }
                    if !selection {
                        return Err(error("relationship leaves the saved world"));
                    }
                    *target = *external.entry(uid).or_insert(*target);
                }
            }
            if !edges.is_empty() {
                collected.push((codec, edges));
            }
        }
        for (i, target) in external.values().enumerate() {
            let ordinal =
                u32::try_from(rows.len() + i).map_err(|_| error("too many scene endpoints"))?;
            ordinals.insert(*target, ordinal);
        }
        for (codec, targets) in collected {
            let mut edges: Edges = targets
                .into_iter()
                .map(|(s, target)| {
                    let t = ordinals[&target];
                    if codec.symmetric() && t < s {
                        (t, s)
                    } else {
                        (s, t)
                    }
                })
                .collect();
            edges.sort_unstable();
            if codec.symmetric() {
                edges.dedup();
            }
            graph.edges.push((codec, edges));
        }
        graph.encode(bytes, rows.len(), external.len())
    }
}

impl<'a> SceneGraph<'a> {
    /// Serialize the resolved projection only after checking it under the loader's rules.
    fn encode(mut self, bytes: &mut Vec<u8>, locals: usize, externals: usize) -> Result<()> {
        self.validate(locals, externals)?;
        count(bytes, self.meta.len())?;
        for meta in self.meta {
            count(bytes, meta.row)?;
            bytes.push(meta.flags);
            blob(bytes, meta.name.as_bytes())?;
        }
        count(bytes, self.edges.len())?;
        for (codec, edges) in self.edges {
            blob(bytes, codec.name.as_bytes())?;
            bytes.push(codec.flags);
            count(bytes, edges.len())?;
            for (source, target) in edges {
                bytes.extend_from_slice(&source.to_le_bytes());
                bytes.extend_from_slice(&target.to_le_bytes());
            }
        }
        Ok(())
    }

    /// A live endpoint outside this file can acquire a reciprocal component during import.
    pub(super) fn capture_residents(&self, world: &mut World, n: usize, external: &[Entity]) {
        let targets = self
            .edges
            .iter()
            .filter(|(codec, _)| codec.symmetric())
            .flat_map(|(_, pairs)| pairs)
            .filter_map(|&(_, target)| (target as usize).checked_sub(n))
            .map(|index| external[index]);
        world.touch_many(targets);
    }

    /// Validate the full metadata and graph against the destination before mutation.
    pub(super) fn read(
        world: &World,
        file: &mut Cursor<'a>,
        n: usize,
        external: &[Entity],
    ) -> Result<Self> {
        let mut meta = Vec::new();
        let items = file.count()?;
        if items > n {
            return Err(error("too many metadata rows"));
        }
        for _ in 0..items {
            let row = file.count()?;
            let flags = file.take(1)?[0];
            let name = file.text()?;
            if row >= n
                || meta.last().is_some_and(|m: &Meta<'_>| m.row >= row)
                || flags & !(DISABLED_FLAG | PREFAB_FLAG) != 0
                || name.contains(NAME_SEPARATOR)
                || (name.is_empty() && flags == 0)
            {
                return Err(error("invalid entity metadata"));
            }
            meta.push(Meta {
                row,
                flags,
                name,
                scope: None,
            });
        }
        let mut edges = Vec::new();
        let mut seen = FxHashSet::default();
        for _ in 0..file.count()? {
            let name = file.text()?;
            let codec = world
                .reflection
                .relations
                .get(name)
                .copied()
                .or_else(|| {
                    builtins()
                        .into_iter()
                        .find(|&(n, _)| n == name)
                        .map(|(_, c)| c)
                })
                .ok_or_else(|| error("unregistered relation"))?;
            if file.take(1)?[0] != codec.flags || !seen.insert(name) {
                return Err(error("conflicting relation declaration"));
            }
            edges.push((codec, read_edges(file)?));
        }
        let mut graph = Self { meta, edges };
        graph.validate(n, external.len())?;
        for (codec, pairs) in &graph.edges {
            for &(_, target) in pairs {
                if let Some(i) = (target as usize).checked_sub(n)
                    && world.contains(external[i])
                {
                    codec.check_external(world, external[i], None)?;
                }
            }
        }
        for m in &graph.meta {
            if m.name.is_empty() {
                continue;
            }
            let existing_scope = match m.scope {
                None => Some(None),
                Some(p) => (p as usize).checked_sub(n).map(|i| Some(external[i])),
            };
            if existing_scope.is_some_and(|p| world.names.in_scope(p, m.name).is_some()) {
                return Err(error("duplicate scoped name"));
            }
        }
        Ok(graph)
    }

    /// Check intrinsic graph rules in ordinal space, independent of any destination occupancy.
    fn validate(&mut self, locals: usize, externals: usize) -> Result<()> {
        let mut parents = FxHashMap::default();
        for (codec, pairs) in &self.edges {
            let prefabs = (codec.ty == TypeId::of::<InstanceOf>()).then(|| {
                self.meta
                    .iter()
                    .filter(|m| m.flags & PREFAB_FLAG != 0)
                    .map(|m| m.row as u32)
                    .collect::<FxHashSet<_>>()
            });
            let mut occupied = FxHashSet::default();
            let mut previous = None;
            for &(source, target) in pairs {
                if source as usize >= locals
                    || target as usize >= locals + externals
                    || (codec.symmetric() && source > target)
                    || previous.is_some_and(|pair| pair >= (source, target))
                {
                    return Err(error("invalid relation endpoints"));
                }
                previous = Some((source, target));
                if codec.exclusive()
                    && (!occupied.insert(source)
                        || (codec.symmetric() && source != target && !occupied.insert(target)))
                {
                    return Err(error("conflicting exclusive relationship"));
                }
                if (target as usize) < locals
                    && prefabs.as_ref().is_some_and(|ids| !ids.contains(&target))
                {
                    return Err(error("instance target is not a prefab"));
                }
            }
            if codec.ty == TypeId::of::<ChildOf>() {
                parents = check_tree(pairs)?;
            } else if codec.ty == TypeId::of::<InstanceOf>() {
                check_tree(pairs)?;
            }
        }
        let mut names = FxHashSet::default();
        for m in &mut self.meta {
            if !m.name.is_empty() {
                m.scope = parents.get(&(m.row as u32)).copied();
                if !names.insert((m.scope, m.name)) {
                    return Err(error("duplicate scoped name"));
                }
            }
        }
        Ok(())
    }

    /// Fold the dense markers and the built-in hierarchy edges into the new rows' tables, so
    /// [`SceneGraph::publish`] writes them in place instead of migrating each row again. `uids`
    /// are the rows' final identities.
    pub(super) fn shapes(
        &self,
        w: &mut World,
        tables: &mut [u32],
        uids: &[Uid],
        external: &[Entity],
    ) {
        // Each marker is prepared once, and only when some row carries it.
        let mut disabled = None;
        let mut prefab = None;
        for m in &self.meta {
            if m.flags & DISABLED_FLAG != 0 {
                let id = *disabled
                    .get_or_insert_with(|| w.prepare::<Disabled>().expect("built-in marker"));
                tables[m.row] = w.tables.edge(tables[m.row], id, w.change_tick);
            }
            if m.flags & PREFAB_FLAG != 0 {
                let id =
                    *prefab.get_or_insert_with(|| w.prepare::<Prefab>().expect("built-in marker"));
                tables[m.row] = w.tables.edge(tables[m.row], id, w.change_tick);
            }
        }
        let n = tables.len();
        let target = |w: &World, t: u32| match (t as usize).checked_sub(n) {
            None => Some(uids[t as usize]),
            Some(i) => w.uid(external[i]),
        };
        for (codec, pairs) in &self.edges {
            if let Some(in_place) = codec.in_place {
                (in_place.fold)(w, tables, pairs, &target);
            }
        }
    }

    /// Publish on new rows after component columns are complete, into the tables
    /// [`SceneGraph::shapes`] prepared. Names follow the final hierarchy.
    pub(super) fn publish(
        self,
        w: &mut World,
        entities: &[Entity],
        tables: &[u32],
        external: &[Entity],
        notices: &mut Notices,
    ) {
        let endpoints;
        let endpoints = if external.is_empty() {
            entities
        } else {
            endpoints = [entities, external].concat();
            &endpoints[..]
        };
        for m in &self.meta {
            let (e, table) = (entities[m.row], tables[m.row]);
            if m.flags & DISABLED_FLAG != 0 {
                let id = w.registry.find::<Disabled>().unwrap().index as usize;
                w.push_typed(e, table, id, Disabled);
            }
            if m.flags & PREFAB_FLAG != 0 {
                let id = w.registry.find::<Prefab>().unwrap().index as usize;
                w.push_typed(e, table, id, Prefab);
            }
        }
        for (codec, mut edges) in self.edges {
            if !external.is_empty() {
                edges.retain(|&(s, t)| {
                    let target = endpoints[t as usize];
                    if (t as usize) < entities.len() || w.contains(target) {
                        return true;
                    }
                    w.external.defer(DeferredEdge {
                        codec,
                        source: entities[s as usize],
                        target,
                    });
                    false
                });
            }
            match codec.in_place {
                Some(in_place) => (in_place.import)(w, endpoints, tables, &edges, notices),
                None => (codec.publish)(w, endpoints, &edges, notices),
            }
        }
        for m in self.meta {
            if !m.name.is_empty() {
                w.names.assign(
                    entities[m.row],
                    m.scope.map(|p| endpoints[p as usize]),
                    m.name.into(),
                );
            }
        }
    }
}

/// Decode the bounded pair array. The graph validates ordinals and policy after decoding.
fn read_edges(file: &mut Cursor<'_>) -> Result<Edges> {
    let count = file.count()?;
    let pairs = file.take(
        count
            .checked_mul(8)
            .ok_or_else(|| error("invalid edge count"))?,
    )?;
    let mut edges = Vec::with_capacity(count);
    for pair in pairs.chunks_exact(8) {
        let a = u32::from_le_bytes(pair[..4].try_into().unwrap());
        let b = u32::from_le_bytes(pair[4..].try_into().unwrap());
        edges.push((a, b));
    }
    Ok(edges)
}

/// Linear-time color walk over the sparse parent directory, independent of hierarchy depth.
fn check_tree(edges: &[(u32, u32)]) -> Result<FxHashMap<u32, u32>> {
    let parents: FxHashMap<_, _> = edges.iter().copied().collect();
    let mut seen = FxHashMap::default();
    for &(origin, _) in edges {
        let mut cursor = origin;
        while let Some(&parent) = parents.get(&cursor) {
            if let Some(&first) = seen.get(&cursor) {
                if first == origin {
                    return Err(error("cyclic relationship"));
                }
                break;
            }
            seen.insert(cursor, origin);
            cursor = parent;
        }
    }
    Ok(parents)
}
