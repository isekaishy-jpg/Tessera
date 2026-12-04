//! Reflected event channels: registration by stable name, reads of the current frame's events as
//! reflected values, and sends built from logical values.

use super::{LazyPlan, plan};
use crate::column::Owned;
use crate::reflect::{DynError, DynValue, Planned, Result, SchemaInfo, ValuePlan, error};
use crate::world::World;
use crate::world::schedule::events::Events;
use crate::{Reflect, Schema, WorldId};
use std::any::TypeId;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A reflected event type of one world.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct EventId {
    /// Owner of the registration.
    world: WorldId,
    /// Position in the world's event catalog.
    index: u32,
}

/// Borrow event `i` of the current frame.
type Get = fn(&Events, usize) -> Option<&dyn Reflect>;

/// One reflected event type and its erased access to the world's event channels.
#[derive(Clone)]
struct EventEntry {
    /// The Rust type, which keys the event channel.
    ty: TypeId,
    /// Logical schema.
    schema: Arc<Schema>,
    /// Annotations in the schema's node numbering.
    info: Arc<SchemaInfo>,
    /// Construction plan, built on first send.
    plan: LazyPlan,
    /// Number of events of the current frame.
    len: fn(&Events) -> usize,
    /// Borrow one event of the current frame.
    get: Get,
    /// Construction from a logical value.
    build: fn(&World, &ValuePlan, &DynValue) -> std::result::Result<Owned, DynError>,
    /// Append a built event to the pending frame.
    push: fn(&mut Events, Owned),
}

/// Reflected event types by position and by stable name.
#[derive(Clone, Default)]
pub(in crate::world) struct EventCatalog {
    /// Registrations in order.
    entries: Vec<EventEntry>,
    /// Positions by stable name.
    names: BTreeMap<String, usize>,
}

/// The event access of an unknown id: no events.
fn none(_: &Events, _: usize) -> Option<&dyn Reflect> {
    None
}

impl World {
    /// Expose an event type's schema in this world under its stable name and create its channel.
    /// A repeated call returns the same id; another type under the name is refused.
    pub fn reflect_event<T: Reflect>(&mut self) -> Result<EventId> {
        let name = T::stable_name();
        if name.trim().is_empty() {
            return Err(error("empty event name"));
        }
        let catalog = &self.reflection.events;
        if let Some(&index) = catalog.names.get(name) {
            return if catalog.entries[index].ty == TypeId::of::<T>() {
                Ok(self.event_id(index))
            } else {
                Err(error(format!("event name already registered: {name}")))
            };
        }
        let Planned { schema, info, .. } = Schema::planned::<T>();
        schema.validate()?;
        info.validate(&schema)?;
        self.events.open::<T>();
        let catalog = &mut self.reflection.events;
        let index = catalog.entries.len();
        catalog.entries.push(EventEntry {
            ty: TypeId::of::<T>(),
            schema: Arc::new(schema),
            info: Arc::new(info),
            plan: LazyPlan::default(),
            len: |events| events.read::<T>().len(),
            get: |events, i| Some(events.read::<T>().get(i)? as &dyn Reflect),
            build: |w, plan, value| plan.build::<T>(value, w).map(|v| Box::new(v) as Owned),
            push: |events, value| {
                events.send(*value.downcast::<T>().expect("event of its registered type"));
            },
        });
        catalog.names.insert(name.to_owned(), index);
        Ok(self.event_id(index))
    }

    /// Find a reflected event type by its stable name.
    pub fn reflected_event(&self, name: &str) -> Option<EventId> {
        let index = *self.reflection.events.names.get(name)?;
        Some(self.event_id(index))
    }

    /// Every reflected event type by stable name, in name order.
    pub fn reflected_events(&self) -> impl Iterator<Item = (&str, EventId)> {
        let catalog = &self.reflection.events;
        catalog
            .names
            .iter()
            .map(|(name, &index)| (name.as_str(), self.event_id(index)))
    }

    /// The logical schema of a reflected event type; `None` for an id of another world.
    pub fn event_schema(&self, id: EventId) -> Option<&Arc<Schema>> {
        Some(&self.event_entry(id)?.schema)
    }

    /// The annotations of a reflected event type in its schema's node numbering; `None` for an
    /// id of another world.
    pub fn event_annotations(&self, id: EventId) -> Option<&Arc<SchemaInfo>> {
        Some(&self.event_entry(id)?.info)
    }

    /// The current frame's events of a reflected type, in publication order, as `EventReader`
    /// sees them. Empty for an id of another world.
    pub fn read_events(&self, id: EventId) -> impl ExactSizeIterator<Item = &dyn Reflect> {
        let entry = self.event_entry(id);
        let len = entry.map_or(0, |entry| (entry.len)(&self.events));
        let get = entry.map_or(none as Get, |entry| entry.get);
        let events = &self.events;
        (0..len).map(move |i| get(events, i).expect("an index below the frame's length"))
    }

    /// Send an event built from `value` to the pending frame, as an `EventWriter` publication:
    /// readers see it after the next frame boundary. Members `value` leaves out take their
    /// declared defaults, else their missing values. Every entity in `value` must be alive. An
    /// id of another world is `DynError::Invalid`.
    pub fn send_event(
        &mut self,
        id: EventId,
        value: &DynValue,
    ) -> std::result::Result<(), DynError> {
        let entry = self.event_entry(id).ok_or_else(|| DynError::Invalid {
            path: String::new(),
            message: "event of another world".to_owned(),
        })?;
        let (build, push) = (entry.build, entry.push);
        self.check_entities("", value)?;
        let built = build(self, plan(&entry.plan, &entry.schema)?, value)?;
        push(&mut self.events, built);
        Ok(())
    }

    /// The id of catalog position `index` in this world.
    fn event_id(&self, index: usize) -> EventId {
        EventId {
            world: self.id,
            index: index as u32,
        }
    }

    /// The registration an id of this world names.
    fn event_entry(&self, id: EventId) -> Option<&EventEntry> {
        if id.world != self.id {
            return None;
        }
        self.reflection.events.entries.get(id.index as usize)
    }
}
