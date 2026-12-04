//! Deterministic world files and transactional publication of fully decoded values.

use super::World;
use super::relation::Notices;
use crate::identity;
use crate::reflect::{DecodePlan, Decoder, Encoder, Result, VariantAliases, error};
use crate::{Component, Entity, Reflect, Schema, Uid};
use frame::{Cursor, blob, count};
use graph::SceneGraph;
use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod column;
mod frame;
pub(super) mod graph;
mod runtime;
pub(super) mod scene;
mod shared;

pub use scene::LoadOptions;

/// The first six signature bytes; the family byte and the format version follow.
const PREFIX: &[u8; 6] = b"TSECS\0";

/// Family byte of a world file.
const PLAIN: u8 = 1;

/// Family byte of a scene file, which includes the external endpoint directory after its local
/// identities.
const EXTENDED: u8 = 2;

/// Format version this build writes. Version 1 adds option and `DVec3` values, version 2 runtime
/// records with string, entity and enum leaves; a build reads every version up to its own, since
/// an older file holds none of them.
const FORMAT: u8 = 2;

/// Section tag of a dense component column.
const DENSE_TAG: u8 = 0;

/// Section tag of a sparse component column.
const SPARSE_TAG: u8 = 1;

/// Section tag of a toggle component column.
const TOGGLE_TAG: u8 = 2;

/// Section tag of a singleton resource.
const RESOURCE_TAG: u8 = 3;

/// Section tag of a shared value dictionary.
const SHARED_TAG: u8 = 4;

/// Bytes of a section header: the record count and the payload size, each a `u32`.
const SECTION_HEADER: usize = 8;

/// Component and resource namespaces are independent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Role {
    /// Per-entity values.
    Component,
    /// One typed singleton.
    Resource,
    /// Interned value shared by all rows of a table.
    Shared,
}

/// Data initialized and owned by a private import until the file has passed validation.
trait Pending {
    /// Prepare final tables and intern shared values before any rows become live.
    fn shapes(&mut self, _: &mut World, _: &mut [u32]) {}

    /// Publish values and return any replaced singleton to drop after structural publication.
    fn publish(
        self: Box<Self>,
        world: &mut World,
        entities: &[Entity],
        shapes: &[u32],
    ) -> Option<Box<dyn Any + Send + Sync>>;
}

/// Save a component or resource into an already bounded section.
type Save = fn(&World, &[(Uid, Entity)], &mut Encoder<'_>) -> Result<usize>;

/// Decode a complete component or resource section.
type Stage = fn(usize, usize, &mut Decoder<'_, '_>) -> Result<Box<dyn Pending>>;

/// Rebind entity fields in a resource after its owner's explicit clone policy runs.
type ResourceMap = Arc<dyn Fn(&mut dyn Any, &dyn Fn(Entity) -> Entity) -> Result<()> + Send + Sync>;

/// Registered Rust operations. No Rust type identity is written to the file.
#[derive(Clone)]
pub(super) struct Codec {
    /// Set only for registered singleton types.
    resource_map: Option<ResourceMap>,
    /// Local identity catches two types claiming one stable wire name.
    pub(super) ty: TypeId,
    /// Per-type storage tag or singleton.
    tag: u8,
    /// Logical definition pinned independently of world storage.
    schema: Arc<Schema>,
    /// Local read aliases, mapped by target node.
    aliases: VariantAliases,
    /// Serialize through shared typed borrows.
    save: Save,
    /// Initialize values into staging.
    stage: Stage,
}

impl World {
    /// Remap registered singleton references in an independent snapshot.
    pub(super) fn remap_resources(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
        for codec in self.reflection.codecs.values() {
            if let Some(visit) = &codec.resource_map
                && let Some(resource) = self.resources.get_mut(&codec.ty)
            {
                visit(resource.as_mut(), map)?;
            }
        }
        Ok(())
    }

    /// Persist this component by its reflection name and register field access.
    pub fn persist<T: Reflect + Component>(&mut self) -> Result<()> {
        if self.has_codec::<T>(Role::Component)? {
            return Ok(());
        }
        if T::MANAGED {
            return Err(error("managed components persist through their owning API"));
        }
        Self::validate_storage::<T>().map_err(|e| error(e.to_string()))?;
        let id = self.reflect::<T>()?;
        self.prepare_writable::<T>()
            .map_err(|e| error(e.to_string()))?;
        let descriptor = &self.reflection.components[&(id.index as usize)];
        self.reflection.codecs.insert(
            (Role::Component, T::stable_name().into()),
            column::component::<T>(descriptor.schema.clone(), descriptor.aliases.clone()),
        );
        self.single_transfer = None;
        Ok(())
    }

    /// Persist a singleton by its reflection name and register field access, as
    /// `reflect_resource` does. An import replaces the previous value.
    pub fn persist_resource<T: Reflect>(&mut self) -> Result<()> {
        if self.has_codec::<T>(Role::Resource)? {
            return Ok(());
        }
        let entry = self.resource_registration::<T>()?;
        let codec = column::resource::<T>(
            Arc::clone(&entry.schema),
            entry.aliases.clone(),
            Arc::clone(&entry.references),
        );
        self.reflection
            .codecs
            .insert((Role::Resource, T::stable_name().into()), codec);
        Ok(())
    }

    /// Recognize repeated registrations and reject a competing type before building its schema.
    fn has_codec<T: Reflect>(&self, role: Role) -> Result<bool> {
        let key = (role, T::stable_name().to_owned());
        if key.1.trim().is_empty() {
            return Err(error("empty persistence name"));
        }
        if let Some(previous) = self.reflection.codecs.get(&key) {
            return if previous.ty == TypeId::of::<T>() {
                Ok(true)
            } else {
                Err(error("duplicate persistence name"))
            };
        }
        Ok(false)
    }

    /// Encode entities in stable UID order, their registered values and their graph.
    pub fn save(&self) -> Result<Vec<u8>> {
        let mut rows = Vec::with_capacity(self.len());
        for table in &self.tables.list {
            for &e in &table.entities {
                rows.push((self.uids[e.index() as usize].unwrap(), e));
            }
        }
        rows.sort_unstable_by_key(|row| row.0);
        self.save_rows(&rows, false)
    }

    /// Encode either a complete world or a selection with an explicit external directory.
    fn save_rows(&self, rows: &[(Uid, Entity)], selection: bool) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(rows.len().saturating_mul(32));
        let extended = selection
            || self
                .reflection
                .codecs
                .keys()
                .any(|(role, _)| *role == Role::Shared);
        bytes.extend_from_slice(PREFIX);
        bytes.extend_from_slice(&[if extended { EXTENDED } else { PLAIN }, FORMAT]);
        count(&mut bytes, rows.len())?;
        for &(uid, _) in rows {
            bytes.extend_from_slice(&uid.get().to_le_bytes());
        }
        let external = RefCell::new(BTreeMap::new());
        let resolve = |e| {
            if !selection {
                return self.uid(e).or_else(|| {
                    let uid = self.external.uids.get(&e).copied()?;
                    self.resolve(uid).map(|_| uid)
                });
            }
            let uid = self.saved_uid(e)?;
            if rows.binary_search_by_key(&uid, |row| row.0).is_err() {
                external.borrow_mut().insert(uid, e);
            }
            Some(uid)
        };
        let ids = |e| resolve(e).map(Uid::get);
        let section_count = bytes.len();
        count(&mut bytes, 0)?;
        let mut sections = 0u32;
        for ((role, name), codec) in &self.reflection.codecs {
            if selection && *role == Role::Resource {
                continue;
            }
            let start = bytes.len();
            bytes.push(codec.tag);
            blob(&mut bytes, name.as_bytes())?;
            frame::schema(&mut bytes, &*codec.schema)?;
            let header = bytes.len();
            bytes.resize(header + SECTION_HEADER, 0);
            let records = (codec.save)(self, rows, &mut Encoder::new(&mut bytes, &ids))?;
            if records == 0 {
                bytes.truncate(start);
                continue;
            }
            let extent = u32::try_from(bytes.len() - header - SECTION_HEADER)
                .map_err(|_| error("section too large"))?;
            let fields = [(records as u32).to_le_bytes(), extent.to_le_bytes()];
            bytes[header..header + SECTION_HEADER].copy_from_slice(fields.as_flattened());
            sections += 1;
        }
        bytes[section_count..section_count + 4].copy_from_slice(&sections.to_le_bytes());
        self.save_runtime(rows, &mut bytes, &ids)?;
        let mut external = external.into_inner();
        self.save_graph(rows, &mut bytes, selection, &mut external)?;
        if extended {
            scene::insert_directory(&mut bytes, section_count, external)?;
        }
        Ok(bytes)
    }

    /// Merge a complete file into this world, returning the new entities in file order.
    pub fn load(&mut self, bytes: &[u8]) -> Result<Vec<Entity>> {
        self.load_with(bytes, LoadOptions::default())
    }

    /// Decode a world or scene atomically under the caller's identity and reference policy.
    pub fn load_with(&mut self, bytes: &[u8], options: LoadOptions) -> Result<Vec<Entity>> {
        let mut file = Cursor(bytes);
        let [family, version] = match file.take(PREFIX.len() + 2)?.split_at(PREFIX.len()) {
            (prefix, &[family @ (PLAIN | EXTENDED), version]) if prefix == PREFIX => {
                [family, version]
            }
            _ => return Err(error("unsupported ECS file signature")),
        };
        if version > FORMAT {
            return Err(error(format!(
                "unsupported ECS file format version {version}; this build reads up to {FORMAT}"
            )));
        }
        let extended = family == EXTENDED;
        let n = file.count()?;
        let directory = file.take(n.checked_mul(8).ok_or_else(|| error("invalid UID count"))?)?;
        let mut uids = Vec::with_capacity(n);
        for raw in directory.chunks_exact(8) {
            let uid = Uid::new(u64::from_le_bytes(raw.try_into().unwrap()))
                .ok_or_else(|| error("invalid zero UID"))?;
            if uids.last().is_some_and(|previous| *previous >= uid)
                || (!options.fresh_uids && self.resolve(uid).is_some())
            {
                return Err(error("duplicate or unordered entity identity"));
            }
            uids.push(uid);
        }
        let outside =
            scene::Endpoints::read(&mut file, extended, &uids, self, options.keep_external)?;
        let mut tickets = self.pool.reserve_many(self.id, n);
        let entities = tickets.entities().to_vec();
        let resolve = |raw| {
            let uid = Uid::new(raw)?;
            if let Ok(i) = uids.binary_search(&uid) {
                Some(entities[i])
            } else {
                outside
                    .uids
                    .binary_search(&uid)
                    .ok()
                    .map(|i| outside.handles[i])
            }
        };
        let mut columns = Vec::new();
        let mut seen = BTreeSet::new();
        for _ in 0..file.count()? {
            let tag = file.take(1)?[0];
            let role = match tag {
                RESOURCE_TAG => Role::Resource,
                SHARED_TAG => Role::Shared,
                _ => Role::Component,
            };
            let name = file.text()?;
            let key = (role, name.to_owned());
            let codec = self
                .reflection
                .codecs
                .get(&key)
                .ok_or_else(|| error("unregistered type"))?;
            if codec.tag != tag || !seen.insert(key) {
                return Err(error("conflicting section"));
            }
            let source = file.schema()?;
            let plan = DecodePlan::new(source, &codec.schema, &codec.aliases)?;
            let records = file.count()?;
            let mut input = Decoder::new(file.blob()?, &plan, &resolve, self);
            columns.push((codec.stage)(n, records, &mut input)?);
            if !input.remaining().is_empty() {
                return Err(error("trailing component data"));
            }
        }
        self.stage_runtime(&mut file, n, &mut columns, &resolve, options.drop_fields)?;
        let graph = SceneGraph::read(self, &mut file, n, &outside.handles)?;
        if !file.0.is_empty() {
            return Err(error("trailing world data"));
        }
        graph.capture_residents(self, n, &outside.handles);
        if !options.fresh_uids {
            identity::import(&uids);
        }
        identity::import(&outside.uids);
        for (token, uid) in outside.tokens {
            self.external.bind(token, uid);
        }
        let identities = if options.fresh_uids {
            // Fresh allocation is increasing, as is the validated local directory. Skip an
            // accidental match with a foreign template without reserving its pages globally.
            let mut template = uids.iter().copied().peekable();
            (0..n)
                .map(|_| {
                    loop {
                        let candidate = self.identities.allocate();
                        while template.next_if(|saved| *saved < candidate).is_some() {}
                        if template.next_if_eq(&candidate).is_none() {
                            break candidate;
                        }
                    }
                })
                .collect()
        } else {
            uids
        };
        let mut shapes = vec![0; n];
        for column in &mut columns {
            column.shapes(self, &mut shapes);
        }
        graph.shapes(self, &mut shapes, &identities, &outside.handles);
        for ((&entity, &uid), &shape) in entities.iter().zip(&identities).zip(&shapes) {
            self.activate_uid(entity, shape, uid);
            tickets.commit();
        }
        self.tables.counters.spawns += n as u64;
        let replaced: Vec<_> = columns
            .into_iter()
            .filter_map(|column| column.publish(self, &entities, &shapes))
            .collect();
        let mut notices = Notices::for_residents(outside.handles.iter().copied());
        graph.publish(self, &entities, &shapes, &outside.handles, &mut notices);
        self.publish_import(&entities, notices);
        drop(replaced);
        Ok(entities)
    }
}
