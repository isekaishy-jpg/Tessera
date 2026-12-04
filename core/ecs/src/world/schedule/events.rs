//! Ordered frame events and entity-addressed wakeups.

use super::World;
use crate::Entity;
use rustc_hash::FxHashMap;
use std::any::{Any, TypeId};
use std::sync::Mutex;

/// Two typed buffers per registered event.
#[derive(Default)]
pub(in crate::world) struct Events(FxHashMap<TypeId, Box<dyn Buffered>>);

/// Erased frame rotation for a typed event channel.
trait Buffered: Any + Send + Sync {
    /// Make pending writes visible, recycling the previous read buffer.
    fn rotate(&mut self);
}

/// Typed event channel with no requirement that payloads be cloneable.
struct Channel<T> {
    /// Previous frame in system publication order.
    current: Vec<T>,
    /// Current frame's published writes.
    pending: Vec<T>,
}

impl<T: Send + Sync + 'static> Buffered for Channel<T> {
    fn rotate(&mut self) {
        self.current.clear();
        std::mem::swap(&mut self.current, &mut self.pending);
    }
}

impl Events {
    /// Rotate each active type once at the outer frame boundary.
    pub(super) fn rotate(&mut self) {
        for channel in self.0.values_mut() {
            channel.rotate();
        }
    }

    /// Append this writer's stream when its system publishes.
    pub(super) fn publish<T: Send + Sync + 'static>(&mut self, stream: &mut Vec<T>) {
        if stream.is_empty() {
            return;
        }
        self.channel::<T>().pending.append(stream);
    }

    /// Append one event to the pending frame.
    pub(in crate::world) fn send<T: Send + Sync + 'static>(&mut self, event: T) {
        self.channel::<T>().pending.push(event);
    }

    /// Create the channel of `T` if it does not exist yet.
    pub(in crate::world) fn open<T: Send + Sync + 'static>(&mut self) {
        self.channel::<T>();
    }

    /// The channel of `T`, created on first use.
    fn channel<T: Send + Sync + 'static>(&mut self) -> &mut Channel<T> {
        let channel = self.0.entry(TypeId::of::<T>()).or_insert_with(|| {
            Box::new(Channel::<T> {
                current: Vec::new(),
                pending: Vec::new(),
            })
        });
        (channel.as_mut() as &mut dyn Any)
            .downcast_mut::<Channel<T>>()
            .unwrap()
    }

    /// Borrow the stable buffer shared by readers throughout the frame.
    pub(in crate::world) fn read<T: Send + Sync + 'static>(&self) -> &[T] {
        self.0
            .get(&TypeId::of::<T>())
            .and_then(|c| (c.as_ref() as &dyn Any).downcast_ref::<Channel<T>>())
            .map_or(&[], |channel| channel.current.as_slice())
    }
}

/// Per-type entity wakeups. Insert as a resource to enable automatic frame delivery.
#[derive(Default)]
pub struct Signals {
    /// Producers submit through shared world access.
    pending: Mutex<FxHashMap<TypeId, Vec<Entity>>>,
    /// Stable table and row order, deduplicated at frame start.
    ready: FxHashMap<TypeId, Vec<Entity>>,
}

impl Signals {
    /// Raise a signal of the indicated type for one entity.
    pub fn raise<T: 'static>(&self, entity: Entity) {
        self.pending
            .lock()
            .unwrap()
            .entry(TypeId::of::<T>())
            .or_default()
            .push(entity);
    }

    /// Entities awakened for this type in the current frame.
    pub fn received<T: 'static>(&self) -> &[Entity] {
        self.ready
            .get(&TypeId::of::<T>())
            .map_or(&[], Vec::as_slice)
    }
}

impl World {
    /// Publish frame events and deduplicated signals before evaluating schedule conditions.
    pub(super) fn begin_schedule_frame(&mut self) {
        self.advance_change_tick();
        self.events.rotate();
        let Some(signals) = self
            .resources
            .get_mut(&TypeId::of::<Signals>())
            .and_then(|value| value.downcast_mut::<Signals>())
        else {
            return;
        };
        let pending = signals.pending.get_mut().unwrap();
        for list in signals.ready.values_mut() {
            list.clear();
        }
        std::mem::swap(pending, &mut signals.ready);
        for list in signals.ready.values_mut() {
            let location = |e: Entity| {
                let live = self.slots.get(e.index())?;
                (e.world() == self.id && live.generation == e.generation()).then_some(live.location)
            };
            list.retain(|&e| location(e).is_some());
            list.sort_unstable_by_key(|&e| {
                let at = location(e).unwrap();
                (at.table, at.row)
            });
            list.dedup();
        }
    }
}
