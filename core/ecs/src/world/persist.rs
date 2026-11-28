//! Deterministic world files and transactional publication of fully decoded values.
use super::World;
use crate::reflect::{DecodePlan, Decoder, Encoder, Result, error};
use crate::{Component, Entity, Reflect, Reservation, Schema, Uid};
use std::any::{Any, TypeId};
use std::collections::BTreeSet;
use std::sync::Arc;

mod column;
mod frame;
pub(super) mod graph;
mod runtime;
use frame::{Cursor, blob, count};
use graph::SceneGraph;

/// File signature includes an incompatible format version.
const MAGIC: &[u8; 8] = b"TSECS\0\x01\0";

/// Component and resource namespaces are independent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Role {
    /// Per-entity values.
    Component,
    /// One typed singleton.
    Resource,
}

/// Data initialized and owned by a private import until the file has passed validation.
trait Pending {
    /// Include any dense component in its owner's final table.
    fn shapes(&self, _: &mut World, _: &mut [u32]) {}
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
type ResourceMap = fn(&mut dyn Any, &dyn Fn(Entity) -> Entity);

/// Registered Rust operations. No Rust type identity is written to the file.
#[derive(Clone)]
pub(super) struct Codec {
    /// Set only for registered singleton types.
    resource_map: Option<ResourceMap>,
    /// Local identity catches two types claiming one stable wire name.
    ty: TypeId,
    /// Per-type storage tag or singleton.
    tag: u8,
    /// Logical definition pinned independently of world storage.
    schema: Arc<Schema>,
    /// Serialize through shared typed borrows.
    save: Save,
    /// Initialize values into staging.
    stage: Stage,
}

impl World {
    /// Remap registered singleton references in an independent snapshot.
    pub(super) fn remap_resources(&mut self, map: &dyn Fn(Entity) -> Entity) {
        for codec in self.reflection.codecs.values() {
            if let Some(visit) = codec.resource_map
                && let Some(resource) = self.resources.get_mut(&codec.ty)
            {
                visit(resource.as_mut(), map);
            }
        }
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
        let schema = self.reflection.components[&(id.index as usize)]
            .schema
            .clone();
        self.reflection.codecs.insert(
            (Role::Component, T::stable_name().into()),
            column::component::<T>(schema),
        );
        self.single_transfer = None;
        Ok(())
    }
    /// Persist a singleton by its reflection name. An import replaces the previous value.
    pub fn persist_resource<T: Reflect>(&mut self) -> Result<()> {
        if self.has_codec::<T>(Role::Resource)? {
            return Ok(());
        }
        let codec = column::resource::<T>();
        codec.schema.validate()?;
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
                rows.push((self.uids[e.index as usize].unwrap(), e));
            }
        }
        rows.sort_unstable_by_key(|row| row.0);
        let mut bytes = Vec::with_capacity(rows.len().saturating_mul(32));
        bytes.extend_from_slice(MAGIC);
        count(&mut bytes, rows.len())?;
        for &(uid, _) in &rows {
            bytes.extend_from_slice(&uid.get().to_le_bytes());
        }
        let resolve = |e| self.uid(e);
        let section_count = bytes.len();
        count(&mut bytes, 0)?;
        let mut sections = 0u32;
        for ((_, name), codec) in &self.reflection.codecs {
            let start = bytes.len();
            bytes.push(codec.tag);
            blob(&mut bytes, name.as_bytes())?;
            frame::schema(&mut bytes, &*codec.schema)?;
            let header = bytes.len();
            bytes.resize(header + 8, 0);
            let records = (codec.save)(
                self,
                &rows,
                &mut Encoder {
                    bytes: &mut bytes,
                    ids: &resolve,
                    depth: 0,
                },
            )?;
            if records == 0 {
                bytes.truncate(start);
                continue;
            }
            let extent =
                u32::try_from(bytes.len() - header - 8).map_err(|_| error("section too large"))?;
            bytes[header..header + 4].copy_from_slice(&(records as u32).to_le_bytes());
            bytes[header + 4..header + 8].copy_from_slice(&extent.to_le_bytes());
            sections += 1;
        }
        bytes[section_count..section_count + 4].copy_from_slice(&sections.to_le_bytes());
        self.save_runtime(&rows, &mut bytes)?;
        self.save_graph(&rows, &mut bytes)?;
        Ok(bytes)
    }
    /// Merge a complete file into this world, returning the new entities in file order.
    pub fn load(&mut self, bytes: &[u8]) -> Result<Vec<Entity>> {
        let mut file = Cursor(bytes);
        if file.take(MAGIC.len())? != MAGIC {
            return Err(error("unsupported ECS file signature"));
        }
        let n = file.count()?;
        let directory = file.take(n.checked_mul(8).ok_or_else(|| error("invalid UID count"))?)?;
        let mut uids = Vec::with_capacity(n);
        for raw in directory.chunks_exact(8) {
            let uid = Uid::from_saved(u64::from_le_bytes(raw.try_into().unwrap()))
                .ok_or_else(|| error("invalid zero UID"))?;
            if uids.last().is_some_and(|previous| *previous >= uid) || self.resolve(uid).is_some() {
                return Err(error("duplicate or unordered entity identity"));
            }
            uids.push(uid);
        }
        let tickets: Vec<_> = (0..n).map(|_| self.reserve()).collect();
        let entities: Vec<_> = tickets.iter().map(Reservation::entity).collect();
        let resolve = |raw| {
            let uid = Uid::from_saved(raw)?;
            let i = uids.binary_search(&uid).ok()?;
            Some(entities[i])
        };
        let mut columns = Vec::new();
        let mut seen = BTreeSet::new();
        for _ in 0..file.count()? {
            let tag = file.take(1)?[0];
            let role = if tag == 3 {
                Role::Resource
            } else {
                Role::Component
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
            let plan = DecodePlan::new(source, &codec.schema)?;
            let records = file.count()?;
            let mut input = Decoder::new(file.blob()?, &plan, &resolve);
            columns.push((codec.stage)(n, records, &mut input)?);
            if !input.bytes.is_empty() {
                return Err(error("trailing component data"));
            }
        }
        self.stage_runtime(&mut file, n, &mut columns)?;
        let graph = SceneGraph::read(self, &mut file, n)?;
        if !file.0.is_empty() {
            return Err(error("trailing world data"));
        }
        let mut shapes = vec![0; n];
        for column in &columns {
            column.shapes(self, &mut shapes);
        }
        crate::identity::import(&uids);
        for (((ticket, &entity), &uid), &shape) in
            tickets.into_iter().zip(&entities).zip(&uids).zip(&shapes)
        {
            self.activate_uid(entity, shape, uid);
            ticket.commit();
        }
        self.tables.counters.spawns += n as u64;
        let replaced: Vec<_> = columns
            .into_iter()
            .filter_map(|column| column.publish(self, &entities, &shapes))
            .collect();
        graph.publish(self, &entities);
        for &entity in &entities {
            self.observe_spawn(entity);
        }
        self.flush_observers();
        drop(replaced);
        Ok(entities)
    }
}
