//! Stage authoritative edges and names, then rebuild the world's derived indices.
use super::frame::{Cursor, blob, count};
use crate::reflect::{Result, error};
use crate::{ChildOf, Cleanup, Disabled, Entity, InstanceOf, Prefab, Relation, Uid, World};
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::TypeId;
use std::collections::BTreeMap;

/// Source and target ordinals in the saved entity directory.
type Edges = Vec<(u32, u32)>;
/// Enumerate only the marker's live edges in stable directory order.
type Gather = fn(&World, &[(Uid, Entity)]) -> Vec<(u32, Entity)>;
/// Install a set of already validated edges on newly created rows.
type Publish = fn(&mut World, &[Entity], &[(u32, u32)]);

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
    /// Reject an external endpoint that the relation cannot accept in a live world.
    validate_target: fn(&World, Entity, Option<Entity>) -> Result<()>,
    /// Publish one deferred edge unless another selection has supplied the same edge.
    pub(in crate::world) publish_external: fn(&mut World, Entity, Entity),
}
impl RelationCodec {
    /// A symmetric exclusive edge reserves both of its endpoints.
    pub(in crate::world) fn exclusive_pair(self) -> bool {
        self.flags & 3 == 3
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
        let flags = R::EXCLUSIVE as u8
            | ((R::SYMMETRIC as u8) << 1)
            | (u8::from(R::CLEANUP == Cleanup::DespawnSource) << 2);
        Self {
            name: R::stable_name(),
            ty: TypeId::of::<R>(),
            flags,
            publish: World::import_edges::<R>,
            publish_external: |w, source, target| {
                if !w.targets::<R>(source).any(|e| e == target) {
                    w.import_edges::<R>(&[source, target], &[(0, 1)]);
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
}
/// Built-in hierarchies are always part of a world file.
fn builtins() -> [(&'static str, RelationCodec); 2] {
    [
        (ChildOf::stable_name(), RelationCodec::of::<ChildOf>()),
        (InstanceOf::stable_name(), RelationCodec::of::<InstanceOf>()),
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
        let from = bytes.len();
        count(bytes, 0)?;
        let mut entries = 0u32;
        if !self.names.is_empty()
            || self.registry.find::<Prefab>().is_some()
            || self.registry.find::<Disabled>().is_some()
        {
            for (i, &(_, e)) in rows.iter().enumerate() {
                let flags = u8::from(self.get::<Disabled>(e).is_some())
                    | (u8::from(self.get::<Prefab>(e).is_some()) << 1);
                let name = self.name(e).unwrap_or("");
                if flags != 0 || !name.is_empty() {
                    count(bytes, i)?;
                    bytes.push(flags);
                    blob(bytes, name.as_bytes())?;
                    entries += 1;
                }
            }
        }
        bytes[from..from + 4].copy_from_slice(&entries.to_le_bytes());
        if self.graph.is_empty() && self.external.edges.is_empty() {
            return count(bytes, 0);
        }
        let mut ordinals: FxHashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, &(_, e))| (e, i as u32))
            .collect();
        let from = bytes.len();
        count(bytes, 0)?;
        let mut groups = 0u32;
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
        for (name, codec) in kinds {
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
                collected.push((name, codec, edges));
            }
        }
        for (i, target) in external.values().enumerate() {
            let ordinal =
                u32::try_from(rows.len() + i).map_err(|_| error("too many scene endpoints"))?;
            ordinals.insert(*target, ordinal);
        }
        for (name, codec, targets) in collected {
            let mut edges: Edges = targets
                .into_iter()
                .map(|(s, target)| {
                    let t = ordinals[&target];
                    if codec.flags & 2 != 0 && t < s {
                        (t, s)
                    } else {
                        (s, t)
                    }
                })
                .collect();
            edges.sort_unstable();
            if codec.flags & 2 != 0 {
                edges.dedup();
            }
            if edges.is_empty() {
                continue;
            }
            blob(bytes, name.as_bytes())?;
            bytes.push(codec.flags);
            count(bytes, edges.len())?;
            for (source, target) in edges {
                bytes.extend_from_slice(&source.to_le_bytes());
                bytes.extend_from_slice(&target.to_le_bytes());
            }
            groups += 1;
        }
        bytes[from..from + 4].copy_from_slice(&groups.to_le_bytes());
        Ok(())
    }
}

impl<'a> SceneGraph<'a> {
    /// Validate the full metadata and graph against the destination before mutation.
    pub(super) fn read(
        world: &World,
        file: &mut Cursor<'a>,
        n: usize,
        external: &[Entity],
    ) -> Result<Self> {
        let mut meta = Vec::new();
        let mut prefabs = FxHashSet::default();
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
                || flags > 3
                || name.contains('/')
                || (name.is_empty() && flags == 0)
            {
                return Err(error("invalid entity metadata"));
            }
            if flags & 2 != 0 {
                prefabs.insert(row);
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
        let mut parents = FxHashMap::default();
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
            let group = read_edges(file, n, &codec, &prefabs, world, external)?;
            if codec.ty == TypeId::of::<ChildOf>() || codec.ty == TypeId::of::<InstanceOf>() {
                let hierarchy = check_tree(&group)?;
                if codec.ty == TypeId::of::<ChildOf>() {
                    parents = hierarchy;
                }
            }
            edges.push((codec, group));
        }
        let mut names = FxHashSet::default();
        for m in &mut meta {
            if m.name.is_empty() {
                continue;
            }
            let scope = parents.get(&(m.row as u32)).copied();
            m.scope = scope;
            let existing_scope = match scope {
                None => Some(None),
                Some(p) => (p as usize).checked_sub(n).map(|i| Some(external[i])),
            };
            if !names.insert((scope, m.name))
                || existing_scope.is_some_and(|p| world.names.in_scope(p, m.name).is_some())
            {
                return Err(error("duplicate scoped name"));
            }
        }
        Ok(Self { meta, edges })
    }
    /// Publish on new rows after component columns are complete. Names follow the final hierarchy.
    pub(super) fn publish(self, w: &mut World, entities: &[Entity], external: &[Entity]) {
        let endpoints;
        let endpoints = if external.is_empty() {
            entities
        } else {
            endpoints = [entities, external].concat();
            &endpoints[..]
        };
        for m in &self.meta {
            let e = entities[m.row];
            if m.flags & 1 != 0 {
                w.insert_value(e, Disabled).unwrap();
            }
            if m.flags & 2 != 0 {
                w.insert_value(e, Prefab).unwrap();
            }
        }
        for (codec, mut edges) in self.edges {
            if !external.is_empty() {
                edges.retain(|&(s, t)| {
                    let target = endpoints[t as usize];
                    if (t as usize) < entities.len() || w.contains(target) {
                        return true;
                    }
                    w.external.defer(super::scene::DeferredEdge {
                        codec,
                        source: entities[s as usize],
                        target,
                    });
                    false
                });
            }
            (codec.publish)(w, endpoints, &edges);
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

/// Check endpoint bounds and both sides of exclusive symmetric relationships.
fn read_edges(
    file: &mut Cursor<'_>,
    n: usize,
    codec: &RelationCodec,
    prefabs: &FxHashSet<usize>,
    world: &World,
    external: &[Entity],
) -> Result<Edges> {
    let count = file.count()?;
    let pairs = file.take(
        count
            .checked_mul(8)
            .ok_or_else(|| error("invalid edge count"))?,
    )?;
    let mut edges = Vec::with_capacity(count);
    let mut occupied = FxHashSet::default();
    let symmetric = codec.flags & 2 != 0;
    for pair in pairs.chunks_exact(8) {
        let a = u32::from_le_bytes(pair[..4].try_into().unwrap());
        let b = u32::from_le_bytes(pair[4..].try_into().unwrap());
        if a as usize >= n
            || b as usize >= n + external.len()
            || (symmetric && a > b)
            || edges.last().is_some_and(|prev| *prev >= (a, b))
        {
            return Err(error("invalid relation endpoints"));
        }
        if codec.flags & 1 != 0
            && (!occupied.insert(a) || (symmetric && a != b && !occupied.insert(b)))
        {
            return Err(error("conflicting exclusive relationship"));
        }
        if let Some(i) = (b as usize).checked_sub(n) {
            if world.contains(external[i]) {
                codec.check_external(world, external[i], None)?;
            }
        } else if codec.ty == TypeId::of::<InstanceOf>() && !prefabs.contains(&(b as usize)) {
            return Err(error("instance target is not a prefab"));
        }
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
