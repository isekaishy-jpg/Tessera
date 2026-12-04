//! Stable identities at the boundary between a saved selection and its destination.

use super::graph::RelationCodec;
use super::{Cursor, count};
use crate::reflect::{Result, error};
use crate::{Entity, Relation, Uid, World, WorldId};
use rustc_hash::FxHashMap;
use std::any::TypeId;
use std::collections::BTreeMap;

/// Identity and external-reference policy for a world or selected scene file.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadOptions {
    /// Allocate a new UID for each local entity, preserving references within this instance.
    pub fresh_uids: bool,
    /// Keep missing external UIDs in a worker world for resolution at merge.
    pub keep_external: bool,
    /// Load runtime records whose saved declaration has members, array elements or enum
    /// variants the live declaration lacks, dropping those values. Without it such a load is
    /// refused, naming the first eight dropped paths and counting the rest.
    pub drop_fields: bool,
}

/// An edge whose destination was unavailable to a worker.
#[derive(Clone, Copy)]
pub(in crate::world) struct DeferredEdge {
    /// An installed relation type and its wire policy.
    pub(in crate::world) codec: RelationCodec,
    /// Originating live row.
    pub(in crate::world) source: Entity,
    /// A private external token.
    pub(in crate::world) target: Entity,
}

/// Tokens have their own namespace and can never alias a live or future world slot.
#[derive(Clone, Default)]
pub(in crate::world) struct Externals {
    /// Tokens retained by logically decoded component fields.
    pub(in crate::world) uids: FxHashMap<Entity, Uid>,
    /// Canonical token for a UID used by more than one file in this worker.
    tokens: FxHashMap<Uid, Entity>,
    /// Relationships published when their target becomes available.
    pub(in crate::world) edges: FxHashMap<Entity, Vec<DeferredEdge>>,
}

impl Externals {
    /// Preserve aliases carried by a partial transfer while interning a single canonical token.
    pub(in crate::world) fn bind(&mut self, token: Entity, uid: Uid) {
        self.uids.insert(token, uid);
        self.tokens.entry(uid).or_insert(token);
    }

    /// Translate a token to its canonical equivalent within this registry.
    pub(in crate::world) fn canonical(&self, uid: Uid) -> Option<Entity> {
        self.tokens.get(&uid).copied()
    }

    /// Snapshot deferred graph ownership into another namespace.
    pub(in crate::world) fn snapshot(&self, map: &dyn Fn(Entity) -> Entity) -> Self {
        let mut copy = Self {
            uids: self.uids.clone(),
            tokens: self.tokens.clone(),
            edges: FxHashMap::default(),
        };
        for edges in self.edges.values() {
            for &edge in edges {
                copy.defer(DeferredEdge {
                    source: map(edge.source),
                    ..edge
                });
            }
        }
        copy
    }

    /// Store an unbound forward edge under its source for subsequent edits and destruction.
    pub(in crate::world) fn defer(&mut self, mut edge: DeferredEdge) {
        edge.target = self.tokens[&self.uids[&edge.target]];
        self.edges.entry(edge.source).or_default().push(edge);
    }

    /// Remove matching deferred relationships after a successful structural edit.
    pub(in crate::world) fn forget<R: Relation>(&mut self, owner: Entity, target: Option<Uid>) {
        if let Some(edges) = self.edges.get_mut(&owner) {
            edges.retain(|edge| {
                edge.codec.ty != TypeId::of::<R>()
                    || target.is_some_and(|uid| self.uids[&edge.target] != uid)
            });
            if edges.is_empty() {
                self.edges.remove(&owner);
            }
        }
    }
}

/// External endpoint directory in stable wire order and the tokens newly issued by its decoder.
pub(super) struct Endpoints {
    /// All external UIDs, for preventing future issuance of an imported identity.
    pub(super) uids: Vec<Uid>,
    /// Actual destination handles or non-live tokens.
    pub(super) handles: Vec<Entity>,
    /// Tokens to adopt only after all remaining sections have validated.
    pub(super) tokens: FxHashMap<Entity, Uid>,
}

impl Endpoints {
    /// Read a bounded ordered list disjoint from the local directory.
    pub(super) fn read(
        file: &mut Cursor<'_>,
        extended: bool,
        local: &[Uid],
        world: &World,
        keep: bool,
    ) -> Result<Self> {
        let n = if extended { file.count()? } else { 0 };
        let bytes = file.take(
            n.checked_mul(8)
                .ok_or_else(|| error("invalid external count"))?,
        )?;
        if n > u32::MAX as usize - local.len() {
            return Err(error("too many scene endpoints"));
        }
        let mut uids = Vec::with_capacity(n);
        let mut handles = Vec::with_capacity(n);
        let mut tokens = FxHashMap::default();
        let mut namespace = None;
        for raw in bytes.chunks_exact(8) {
            let uid = Uid::new(u64::from_le_bytes(raw.try_into().unwrap()))
                .ok_or_else(|| error("zero external UID"))?;
            if uids.last().is_some_and(|last| *last >= uid) || local.binary_search(&uid).is_ok() {
                return Err(error("overlapping or unordered external UID"));
            }
            let handle = if let Some(e) = world.resolve(uid) {
                e
            } else if keep && let Some(token) = world.external.canonical(uid) {
                token
            } else if keep {
                let tag = *namespace.get_or_insert_with(WorldId::issue);
                let e = Entity::new(tag, handles.len() as u32, 0);
                tokens.insert(e, uid);
                e
            } else {
                return Err(error(format!("missing external UID {}", uid.get())));
            };
            handles.push(handle);
            uids.push(uid);
        }
        Ok(Self {
            uids,
            handles,
            tokens,
        })
    }
}

impl World {
    /// Save selected live entities in UID order. External references keep their origin's UID.
    /// Scene files exclude world resources.
    pub fn save_scene(&self, entities: &[Entity]) -> Result<Vec<u8>> {
        let mut rows = Vec::with_capacity(entities.len());
        for &e in entities {
            rows.push((self.uid(e).ok_or_else(|| error("missing scene entity"))?, e));
        }
        rows.sort_unstable_by_key(|r| r.0);
        if rows.windows(2).any(|p| p[0].0 == p[1].0) {
            return Err(error("duplicate scene entity"));
        }
        self.save_rows(&rows, true)
    }

    /// Resolve an actual row or a previously encoded external endpoint.
    pub(in crate::world) fn saved_uid(&self, e: Entity) -> Option<Uid> {
        self.uid(e).or_else(|| self.external.uids.get(&e).copied())
    }
}

/// Insert the completed external UID directory before payloads, preserving field and graph order.
pub(super) fn insert_directory(
    bytes: &mut Vec<u8>,
    at: usize,
    refs: BTreeMap<Uid, Entity>,
) -> Result<()> {
    let mut header = Vec::with_capacity(4 + 8 * refs.len());
    count(&mut header, refs.len())?;
    for uid in refs.into_keys() {
        header.extend_from_slice(&uid.get().to_le_bytes());
    }
    bytes.splice(at..at, header);
    Ok(())
}
