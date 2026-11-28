//! System parameter declarations and their lifetime-bounded runtime values.

mod dispatch;
pub(super) use dispatch::{run_batch, run_pinned};

use super::commands::{CommandQueue, CommandWriter, Commands};
use super::events::Events;
use super::{ScheduleError, World};
use crate::entity::{Allocator, WorldId};
use crate::world::query::{
    Query,
    system::{Demand, Directory, Selection},
};
use crate::{Component, Entity, QueryAccess, QueryData, QueryFilter, QueryState, Tick};
use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// Immutable row selection, shared with its system cache when the filters are structural.
type Rows = Arc<Selection>;

/// A validated system's declared world and resource borrows.
#[derive(Default)]
pub struct Access {
    /// Resource type and exclusive flag. Immutable duplicates share a grant.
    pub(super) resources: Vec<(TypeId, bool, &'static str)>,
    /// Global world inspection.
    pub(super) world: bool,
    /// A command stream capable of reserving entity IDs.
    pub(super) commands: bool,
    /// Ordered event streams produced at publication.
    pub(super) emits_events: bool,
    /// Filter-qualified component declarations.
    pub(super) queries: Vec<QueryAccess>,
}

impl Access {
    /// Declare one typed resource, rejecting an overlapping writer at registration.
    fn resource<T: 'static>(&mut self, write: bool) -> Result<(), ScheduleError> {
        let id = TypeId::of::<T>();
        if let Some((_, held_write, _)) = self.resources.iter().find(|(key, _, _)| *key == id) {
            if write || *held_write {
                return Err(ScheduleError::Conflict(type_name::<T>().into()));
            }
            return Ok(());
        }
        if write && self.world {
            return Err(ScheduleError::Conflict(type_name::<T>().into()));
        }
        self.resources.push((id, write, type_name::<T>()));
        Ok(())
    }

    /// Does this declaration modify any immediately visible world data?
    pub(super) fn writes_world(&self) -> bool {
        self.resources.iter().any(|(_, write, _)| *write)
            || self.queries.iter().any(QueryAccess::has_writes)
    }

    /// A schedule can pin columns across batches when every query has a structural filter
    /// and every parameter publication only advances private state.
    pub(super) fn stable_selection(&self) -> bool {
        !self.world
            && !self.commands
            && !self.emits_events
            && self.resources.is_empty()
            && self.queries.iter().all(QueryAccess::stable_selection)
    }

    /// Detect immediate conflicts. Deferred publication has its own barrier.
    pub(super) fn conflicts(&self, other: &Self) -> bool {
        (self.world && other.writes_world())
            || (other.world && self.writes_world())
            || self.resources.iter().any(|(key, write, _)| {
                other
                    .resources
                    .iter()
                    .any(|(other_key, other_write, _)| key == other_key && (*write || *other_write))
            })
            || self
                .queries
                .iter()
                .any(|a| other.queries.iter().any(|b| a.conflicts(b)))
    }
}

/// Resolved resource grant, split at the batch boundary.
pub(super) enum ResourceLoan<'w> {
    /// A shared typed resource value.
    Read(&'w (dyn Any + Send + Sync)),
    /// An exclusive typed resource value.
    Write(&'w mut (dyn Any + Send + Sync)),
}

/// Inputs admitted for one ordinary system.
pub(super) struct Inputs<'w> {
    /// Selections transferred exactly once to each query parameter in declaration order.
    selections: Vec<Option<Rows>>,
    /// Workers admitted to parallel row iteration within this function.
    workers: usize,
    /// Allocation directory pinned by the enclosing batch.
    directory: &'w Directory<'w>,
    /// Origin for additional entity reservations.
    pub(super) id: WorldId,
    /// Always safe to reserve without structural publication.
    pub(super) allocator: &'w Allocator,
    /// Optional whole-world read admitted by the planner.
    pub(super) world: Option<&'w World>,
    /// Resource values for this system alone.
    pub(super) resources: Vec<(TypeId, ResourceLoan<'w>)>,
    /// Stable previous-frame event channels.
    pub(super) events: &'w Events,
    /// Explicit removal logs throughout this batch.
    pub(super) removed: &'w HashMap<usize, Vec<Entity>>,
    /// Changes on an explicit clear of removal history.
    pub(super) removal_epoch: u64,
}

/// Temporary context consumed while binding each function argument.
pub struct Context<'w> {
    /// Data previously borrowed for this system.
    inputs: Inputs<'w>,
    /// Valid only for the active invocation.
    commands: Option<&'w mut Commands<'w>>,
}

/// Restrict external implementations of runtime parameter binding.
mod sealed {
    /// Built-in marker.
    pub trait Parameter {}
}

/// Built-in parameter marker accepted by a function system.
pub trait SystemParam: sealed::Parameter + 'static {
    /// Data retained by this system across frames.
    #[doc(hidden)]
    type State: Send + 'static;
    /// Borrowed parameter value passed to the user's function.
    #[doc(hidden)]
    type Item<'w>;
    /// Register access and construct private state.
    #[doc(hidden)]
    fn init(world: &mut World, access: &mut Access) -> Result<Self::State, ScheduleError>;
    /// Contribute the exact eligible rows before storage is borrowed by workers.
    #[doc(hidden)]
    fn select(_: &mut Self::State, _: &World, _: &mut Vec<Rows>) -> Result<(), ScheduleError> {
        Ok(())
    }
    /// Borrow from this invocation's grants.
    #[doc(hidden)]
    fn fetch<'w>(
        state: &'w mut Self::State,
        context: &mut Context<'w>,
    ) -> Result<Self::Item<'w>, ScheduleError>;
    /// Commit private cursors after successful execution and publication.
    #[doc(hidden)]
    fn finish(_: &mut Self::State) {}
    /// Publish after the batch, in system order.
    #[doc(hidden)]
    fn publish(_: &mut Self::State, _: &mut World) {}
    /// Discard unplayed output after an error.
    #[doc(hidden)]
    fn discard(_: &mut Self::State) {}
}

/// Immutable typed resource parameter.
pub struct Res<'w, T>(&'w T);
/// Exclusive typed resource parameter.
pub struct ResMut<'w, T>(&'w mut T);
/// Persistent private system state. Initialized with Default on registration.
pub struct Local<'w, T>(&'w mut T);
/// Read access to a structurally pinned world.
pub struct WorldRef<'w>(&'w World);
/// Temporary allocations scoped to a single system invocation.
pub struct FrameAlloc<'w>(&'w bumpalo::Bump);
/// Typed writes published to the next frame in system order.
pub struct EventWriter<'w, T>(&'w mut Vec<T>);
/// Current frame's events of one type.
pub struct EventReader<'w, T>(&'w [T]);
/// Removed entity incarnations since this system's last successful invocation.
pub struct RemovedComponents<'w, T>(&'w [Entity], PhantomData<fn() -> T>);

/// Forward ordinary pointer-like access to a borrowed parameter.
macro_rules! deref {
    ($name:ident, $target:ty) => {
        impl<T> Deref for $name<'_, T> {
            type Target = $target;
            fn deref(&self) -> &Self::Target {
                self.0
            }
        }
    };
}
deref!(Res, T);
deref!(ResMut, T);
deref!(Local, T);
deref!(EventReader, [T]);
deref!(RemovedComponents, [Entity]);

impl<T> DerefMut for ResMut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0
    }
}
impl<T> DerefMut for Local<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0
    }
}
impl Deref for WorldRef<'_> {
    type Target = World;
    fn deref(&self) -> &World {
        self.0
    }
}
impl<T> EventWriter<'_, T> {
    /// Append one event to this system's ordered output.
    pub fn send(&mut self, event: T) {
        self.0.push(event);
    }
}
impl FrameAlloc<'_> {
    /// Allocate a frame-local copyable value. Owned destructors stay with ordinary Rust owners.
    pub fn alloc<T: Copy>(&self, value: T) -> &mut T {
        self.0.alloc(value)
    }

    /// Copy a temporary slice into the frame arena.
    pub fn copy_slice<T: Copy>(&self, slice: &[T]) -> &mut [T] {
        self.0.alloc_slice_copy(slice)
    }
}

impl<T: Send + Sync + 'static> sealed::Parameter for Res<'static, T> {}
impl<T: Send + Sync + 'static> SystemParam for Res<'static, T> {
    type State = ();
    type Item<'w> = Res<'w, T>;
    fn init(_: &mut World, access: &mut Access) -> Result<(), ScheduleError> {
        access.resource::<T>(false)
    }
    fn fetch<'w>(_: &'w mut (), ctx: &mut Context<'w>) -> Result<Res<'w, T>, ScheduleError> {
        let loan = ctx
            .inputs
            .resources
            .iter()
            .find(|(key, _)| *key == TypeId::of::<T>());
        let Some((_, ResourceLoan::Read(value))) = loan else {
            return Err(ScheduleError::MissingResource(type_name::<T>()));
        };
        Ok(Res((*value).downcast_ref::<T>().unwrap()))
    }
}

impl<T: Send + Sync + 'static> sealed::Parameter for ResMut<'static, T> {}
impl<T: Send + Sync + 'static> SystemParam for ResMut<'static, T> {
    type State = ();
    type Item<'w> = ResMut<'w, T>;
    fn init(_: &mut World, access: &mut Access) -> Result<(), ScheduleError> {
        access.resource::<T>(true)
    }
    fn fetch<'w>(_: &'w mut (), ctx: &mut Context<'w>) -> Result<ResMut<'w, T>, ScheduleError> {
        let resources = &mut ctx.inputs.resources;
        let i = resources
            .iter()
            .position(|(key, _)| *key == TypeId::of::<T>())
            .ok_or(ScheduleError::MissingResource(type_name::<T>()))?;
        let ResourceLoan::Write(value) = resources.swap_remove(i).1 else {
            unreachable!("exclusive resource validated at registration")
        };
        Ok(ResMut(value.downcast_mut::<T>().unwrap()))
    }
}

impl<T: Default + Send + 'static> sealed::Parameter for Local<'static, T> {}
impl<T: Default + Send + 'static> SystemParam for Local<'static, T> {
    type State = T;
    type Item<'w> = Local<'w, T>;
    fn init(_: &mut World, _: &mut Access) -> Result<T, ScheduleError> {
        Ok(T::default())
    }
    fn fetch<'w>(state: &'w mut T, _: &mut Context<'w>) -> Result<Local<'w, T>, ScheduleError> {
        Ok(Local(state))
    }
}

impl sealed::Parameter for WorldRef<'static> {}
impl SystemParam for WorldRef<'static> {
    type State = ();
    type Item<'w> = WorldRef<'w>;
    fn init(_: &mut World, access: &mut Access) -> Result<(), ScheduleError> {
        if access.writes_world() {
            return Err(ScheduleError::Conflict("WorldRef".into()));
        }
        access.world = true;
        Ok(())
    }
    fn fetch<'w>(_: &'w mut (), ctx: &mut Context<'w>) -> Result<WorldRef<'w>, ScheduleError> {
        Ok(WorldRef(ctx.inputs.world.expect("world read validated")))
    }
}

impl sealed::Parameter for FrameAlloc<'static> {}
impl SystemParam for FrameAlloc<'static> {
    type State = bumpalo::Bump;
    type Item<'w> = FrameAlloc<'w>;
    fn init(_: &mut World, _: &mut Access) -> Result<Self::State, ScheduleError> {
        Ok(bumpalo::Bump::new())
    }
    fn fetch<'w>(
        arena: &'w mut Self::State,
        _: &mut Context<'w>,
    ) -> Result<FrameAlloc<'w>, ScheduleError> {
        arena.reset();
        Ok(FrameAlloc(arena))
    }
}

impl sealed::Parameter for &'static mut Commands<'static> {}
impl SystemParam for &'static mut Commands<'static> {
    type State = ();
    type Item<'w> = &'w mut Commands<'w>;
    fn init(_: &mut World, access: &mut Access) -> Result<(), ScheduleError> {
        if access.commands {
            return Err(ScheduleError::Conflict("Commands".into()));
        }
        access.commands = true;
        Ok(())
    }
    fn fetch<'w>(_: &'w mut (), ctx: &mut Context<'w>) -> Result<Self::Item<'w>, ScheduleError> {
        Ok(ctx.commands.take().expect("one command writer per system"))
    }
}

impl<T: Send + Sync + 'static> sealed::Parameter for EventReader<'static, T> {}
impl<T: Send + Sync + 'static> SystemParam for EventReader<'static, T> {
    type State = ();
    type Item<'w> = EventReader<'w, T>;
    fn init(_: &mut World, _: &mut Access) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn fetch<'w>(
        _: &'w mut (),
        ctx: &mut Context<'w>,
    ) -> Result<EventReader<'w, T>, ScheduleError> {
        Ok(EventReader(ctx.inputs.events.read()))
    }
}

impl<T: Send + Sync + 'static> sealed::Parameter for EventWriter<'static, T> {}
impl<T: Send + Sync + 'static> SystemParam for EventWriter<'static, T> {
    type State = Vec<T>;
    type Item<'w> = EventWriter<'w, T>;
    fn init(_: &mut World, access: &mut Access) -> Result<Self::State, ScheduleError> {
        access.emits_events = true;
        Ok(Vec::new())
    }
    fn fetch<'w>(
        state: &'w mut Self::State,
        _: &mut Context<'w>,
    ) -> Result<EventWriter<'w, T>, ScheduleError> {
        Ok(EventWriter(state))
    }
    fn publish(state: &mut Self::State, world: &mut World) {
        world.events.publish(state);
    }
    fn discard(state: &mut Self::State) {
        state.clear();
    }
}

/// Committed and pending observation positions for independent removal readers.
pub struct RemovalCursor {
    /// World-local component index.
    key: usize,
    /// Clear epoch and consumed length of the last successful run.
    last: (u64, usize),
    /// Position observed by the current invocation.
    next: (u64, usize),
}

impl<T: Component> sealed::Parameter for RemovedComponents<'static, T> {}
impl<T: Component> SystemParam for RemovedComponents<'static, T> {
    type State = RemovalCursor;
    type Item<'w> = RemovedComponents<'w, T>;
    fn init(w: &mut World, _: &mut Access) -> Result<Self::State, ScheduleError> {
        w.track_removed::<T>();
        let key = w.register::<T>().index as usize;
        let last = (w.removal_epoch, w.removed[&key].len());
        Ok(RemovalCursor {
            key,
            last,
            next: last,
        })
    }
    fn fetch<'w>(
        state: &'w mut Self::State,
        ctx: &mut Context<'w>,
    ) -> Result<RemovedComponents<'w, T>, ScheduleError> {
        let log = &ctx.inputs.removed[&state.key];
        let epoch = ctx.inputs.removal_epoch;
        let first = if state.last.0 == epoch {
            state.last.1
        } else {
            0
        };
        state.next = (epoch, log.len());
        Ok(RemovedComponents(&log[first..], PhantomData))
    }
    fn finish(state: &mut Self::State) {
        state.last = state.next;
    }
}

/// Persistent scheduled query and its registered parameter ordinal.
pub struct ScheduledState<D: QueryData, F: QueryFilter> {
    /// World-bound standalone table and access cache.
    state: QueryState<D, F>,
    /// Index into this function's query selections.
    ordinal: usize,
    /// Last purely structural selection, invalidated by row moves or table compaction.
    cached: Option<((WorldId, crate::WorldCounters, u64), Rows)>,
    /// Observation time captured before command publication.
    pending: (Tick, u64),
}
impl<D: QueryData + 'static, F: QueryFilter + 'static> sealed::Parameter for Query<'static, D, F> {}
impl<D: QueryData + 'static, F: QueryFilter + 'static> SystemParam for Query<'static, D, F>
where
    D::Plan: Send + 'static,
    F::Plan: Send + 'static,
{
    type State = ScheduledState<D, F>;
    type Item<'w> = Query<'w, D, F>;
    fn init(w: &mut World, access: &mut Access) -> Result<Self::State, ScheduleError> {
        let state = QueryState::new(w)?;
        let a = state.access();
        if (access.world && a.has_writes()) || access.queries.iter().any(|prior| prior.conflicts(a))
        {
            return Err(ScheduleError::Conflict(type_name::<D>().into()));
        }
        let ordinal = access.queries.len();
        access.queries.push(a.clone());
        Ok(ScheduledState {
            state,
            ordinal,
            cached: None,
            pending: (w.tick, w.elapsed_ticks),
        })
    }
    fn select(
        state: &mut Self::State,
        w: &World,
        output: &mut Vec<Rows>,
    ) -> Result<(), ScheduleError> {
        let selected = if D::SLICES && F::TABLE_ONLY {
            let key = (w.id, w.counters(), w.table_revision);
            if let Some((previous, rows)) = &state.cached
                && *previous == key
            {
                Arc::clone(rows)
            } else {
                let rows = Arc::new(state.state.selection(w)?);
                state.cached = Some((key, Arc::clone(&rows)));
                rows
            }
        } else {
            Arc::new(state.state.selection(w)?)
        };
        output.push(selected);
        state.pending = (w.tick, w.elapsed_ticks);
        Ok(())
    }
    fn fetch<'w>(
        state: &'w mut Self::State,
        ctx: &mut Context<'w>,
    ) -> Result<Self::Item<'w>, ScheduleError> {
        let selected = ctx.inputs.selections[state.ordinal]
            .take()
            .expect("query selection consumed once");
        // SAFETY: run_batch validated that no pair of grants overlaps a writable value.
        // Each range is taken once and every borrow ends before this batch publishes.
        Ok(unsafe {
            ctx.inputs
                .directory
                .bind(&state.state, &selected, ctx.inputs.workers)
        })
    }
    fn finish(state: &mut Self::State) {
        state.state.observed(state.pending.0, state.pending.1);
    }
}

/// Type-erased invocation after checking parameters.
pub(super) trait Invoke: Send {
    /// Freeze exact query ranges before lending mutable values and change ticks.
    fn select(&mut self, w: &World, output: &mut Vec<Rows>) -> Result<(), ScheduleError>;
    /// Execute one function on its admitted inputs.
    fn run<'w>(&'w mut self, context: &mut Context<'w>) -> Result<(), ScheduleError>;
    /// Commit private parameter cursors.
    fn finish(&mut self);
    /// Commit parameter-specific outputs.
    fn publish(&mut self, world: &mut World);
    /// Discard unpublished parameter outputs.
    fn discard(&mut self);
}

/// Function registration result, including its retained typed state.
pub struct Registered {
    /// Declaration consulted by the planner.
    pub(super) access: Access,
    /// Type-erased user function and parameter state.
    invoke: Box<dyn Invoke>,
    /// Retained typed command queues.
    commands: CommandQueue,
}

impl Registered {
    /// Invoke with scoped grants; references cannot escape the function call.
    pub(super) fn run(&mut self, inputs: Inputs<'_>) -> Result<(), ScheduleError> {
        let mut writer = CommandWriter {
            allocator: inputs.allocator,
            world: inputs.id,
            stream: &mut self.commands,
        };
        self.invoke.run(&mut Context {
            inputs,
            commands: Some(&mut writer),
        })
    }
    /// Publish buffered work in the schedule's established order.
    pub(super) fn publish(&mut self, world: &mut World) -> Result<(), ScheduleError> {
        self.commands.apply(world)?;
        self.invoke.publish(world);
        self.invoke.finish();
        Ok(())
    }
    /// Release all unpublished state after an interrupted batch.
    pub(super) fn discard(&mut self) {
        self.commands.discard();
        self.invoke.discard();
    }
}

/// An ordinary function whose typed arguments determine its system access.
pub trait IntoSystem<M> {
    /// Resolve the function's parameter tuple in its originating world.
    #[doc(hidden)]
    fn register(self, world: &mut World) -> Result<Registered, ScheduleError>;
}

/// A function and its associated persistent parameter state.
struct Function<F, S, M>(F, S, PhantomData<fn() -> M>);

impl<F: FnMut() + Send + 'static> IntoSystem<fn()> for F {
    fn register(self, _: &mut World) -> Result<Registered, ScheduleError> {
        Ok(Registered {
            access: Access::default(),
            invoke: Box::new(Function::<_, (), fn()>(self, (), PhantomData)),
            commands: CommandQueue::default(),
        })
    }
}

impl<F: FnMut() + Send> Invoke for Function<F, (), fn()> {
    fn select(&mut self, _: &World, _: &mut Vec<Rows>) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn run<'w>(&'w mut self, _: &mut Context<'w>) -> Result<(), ScheduleError> {
        (self.0)();
        Ok(())
    }
    fn finish(&mut self) {}
    fn publish(&mut self, _: &mut World) {}
    fn discard(&mut self) {}
}

/// Implement direct function registration for bounded tuple arities.
macro_rules! function {
    ($($param:ident $i:tt),*) => {
        impl<Func, $($param: SystemParam,)*> IntoSystem<fn($($param),*)> for Func
        where
            Func: FnMut($($param),*) + for<'w> FnMut($($param::Item<'w>),*) + Send + 'static,
        {
            fn register(self, world: &mut World) -> Result<Registered, ScheduleError> {
                let mut access = Access::default();
                let state = ($($param::init(world, &mut access)?,)*);
                Ok(Registered {
                    access,
                    invoke: Box::new(Function::<_, _, fn($($param),*)>(self, state, PhantomData)),
                    commands: CommandQueue::default(),
                })
            }
        }
        impl<Func, $($param: SystemParam,)*> Invoke
            for Function<Func, ($($param::State,)*), fn($($param),*)>
        where
            Func: for<'w> FnMut($($param::Item<'w>),*) + Send + 'static,
        {
            fn select(&mut self, w:&World, output:&mut Vec<Rows>)->Result<(),ScheduleError> {
                $($param::select(&mut self.1.$i, w, output)?;)*
                Ok(())
            }
            fn run<'w>(&'w mut self, context: &mut Context<'w>) -> Result<(), ScheduleError> {
                (self.0)($($param::fetch(&mut self.1.$i, context)?),*);
                Ok(())
            }
            fn finish(&mut self) { $($param::finish(&mut self.1.$i);)* }
            fn publish(&mut self, world: &mut World) {
                $($param::publish(&mut self.1.$i, world);)*
            }
            fn discard(&mut self) {
                $($param::discard(&mut self.1.$i);)*
            }
        }
    };
}
function!(A 0);
function!(A 0, B 1);
function!(A 0, B 1, C 2);
function!(A 0, B 1, C 2, D 3);
function!(A 0, B 1, C 2, D 3, E 4);
function!(A 0, B 1, C 2, D 3, E 4, F 5);
