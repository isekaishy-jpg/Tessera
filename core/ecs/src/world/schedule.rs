//! Deterministic batches, conditions, system state and deferred publication.

use super::World;
use crate::entity::WorldId;
use crate::{QueryError, StorageError};
use graph::Graph;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod commands;
mod control;
pub(super) mod events;
mod graph;
mod param;

pub use commands::Commands;
pub use control::{FixedStep, RunFlags, State, StateMachine, StepCount, in_state};
pub use events::Signals;
pub use param::{
    EventReader, EventWriter, FrameAlloc, IntoSystem, Local, RemovedComponents, Res, ResMut,
    WorldRef,
};

/// Registration, ordering, parameter acquisition or publication failed.
#[derive(Debug, Eq, PartialEq)]
pub enum ScheduleError {
    /// System or set name already exists.
    Duplicate(String),
    /// No item has this name.
    Unknown(String),
    /// Membership target is a system rather than a set.
    ExpectedSet(String),
    /// Actual names on an ordering cycle.
    Cycle(Vec<String>),
    /// Prepared system parameters belong to a different world.
    ForeignWorld,
    /// A state exit started and must be retried or explicitly aborted.
    PendingExit,
    /// A state entry started and must be retried or explicitly aborted.
    PendingEntry,
    /// Two parameters request incompatible access.
    Conflict(String),
    /// A required typed resource is missing.
    MissingResource(&'static str),
    /// A typed query failed preparation.
    Query(QueryError),
    /// An ordered command failed publication.
    Command(StorageError),
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(name) => write!(f, "duplicate schedule name {name}"),
            Self::Unknown(name) => write!(f, "unknown schedule name {name}"),
            Self::ExpectedSet(name) => write!(f, "{name} is not a set"),
            Self::Cycle(names) => write!(f, "schedule cycle through {}", names.join(", ")),
            Self::ForeignWorld => f.write_str("schedule belongs to a different world"),
            Self::PendingExit => f.write_str("state exit is pending"),
            Self::PendingEntry => f.write_str("state entry is pending"),
            Self::Conflict(label) => write!(f, "conflicting system parameter {label}"),
            Self::MissingResource(name) => write!(f, "missing resource {name}"),
            Self::Query(error) => error.fmt(f),
            Self::Command(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ScheduleError {}

impl From<QueryError> for ScheduleError {
    fn from(value: QueryError) -> Self {
        Self::Query(value)
    }
}

/// Optional measurements collected for a single system.
#[derive(Clone, Debug, Default)]
pub struct SystemTiming {
    /// Name from registration.
    pub name: String,
    /// Number of measured invocations.
    pub runs: u64,
    /// Duration of the last measured invocation.
    pub last: Duration,
    /// Arithmetic mean of measured invocations.
    pub mean: Duration,
    /// Threads lent to the last measured invocation, the calling thread included: its share of
    /// the batch's admitted workers, and 1 for an exclusive system. 0 before the first.
    pub workers: usize,
    /// Sum of measured time before rounding the reported mean.
    total: Duration,
}

impl SystemTiming {
    /// Update the running mean without retaining individual samples.
    fn observe(&mut self, (elapsed, workers): (Duration, usize)) {
        self.runs = self.runs.saturating_add(1);
        self.last = elapsed;
        self.workers = workers;
        self.total = self.total.saturating_add(elapsed);
        self.mean = Duration::from_secs_f64(self.total.as_secs_f64() / self.runs as f64);
    }
}

/// A condition is shared by every member of its named set.
type Condition = Box<dyn Fn(&World) -> bool + Send + Sync>;

/// Validated ordinary function or an exclusive world operation.
enum Runner {
    /// Checked system parameters.
    Function(Box<param::Registered>),
    /// Immediate structural access.
    Exclusive(Box<dyn FnMut(&mut World) + Send>),
}

impl Runner {
    /// Whether these systems require a publication boundary.
    fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Function(a), Self::Function(b)) => a.access.conflicts(&b.access),
            _ => true,
        }
    }
}

/// Conditions can be attached to a system or inherited through nested sets.
struct Rule {
    /// Name given to run_if.
    name: String,
    /// Predicate evaluated at a batch boundary.
    check: Condition,
}

/// Stable name graph and retained function state for one world.
#[derive(Default)]
pub struct Schedule {
    /// Bound on first initialization or execution.
    world: Option<WorldId>,
    /// Ordered constraints.
    graph: Graph,
    /// System names, in declaration order.
    names: Vec<String>,
    /// Executable functions in the same order as the graph's system ordinals.
    systems: Vec<Runner>,
    /// Explicit estimated rows of non-query work.
    work: Vec<usize>,
    /// Worker cap resolved once per schedule.
    workers: Option<NonZeroUsize>,
    /// Explicit memberships used for inherited predicates.
    parents: HashMap<String, Vec<String>>,
    /// System and set predicates in registration order.
    rules: Vec<Rule>,
    /// Compiled publication batches.
    batches: Option<Vec<Vec<usize>>>,
    /// Condition indices applicable to each system.
    conditions: Vec<Vec<usize>>,
    /// Profile only when explicitly enabled.
    profile: bool,
    /// Measurements in registration order.
    timings: Vec<SystemTiming>,
    /// Time spent in deferred playback during the last measured frame.
    apply_time: Duration,
}

impl Schedule {
    /// Start an empty schedule.
    pub fn new() -> Self {
        Self::default()
    }

    /// Define the standard engine phases in publication order.
    pub fn with_phases() -> Self {
        let mut schedule = Self::new();
        let phases = [
            "first",
            "pre_update",
            "update",
            "post_update",
            "extract",
            "last",
        ];
        for phase in phases {
            schedule.add_set(phase).unwrap();
        }
        for pair in phases.windows(2) {
            schedule.before(pair[0], pair[1]).unwrap();
        }
        schedule
    }

    /// Add an exclusive system. Its structural changes are immediately visible.
    pub fn add_exclusive(
        &mut self,
        name: &str,
        system: impl FnMut(&mut World) + Send + 'static,
    ) -> Result<(), ScheduleError> {
        self.add_runner(name, Runner::Exclusive(Box::new(system)))
    }

    /// Register a function against its world's query and resource declarations.
    pub fn add<M>(
        &mut self,
        world: &mut World,
        name: &str,
        system: impl IntoSystem<M>,
    ) -> Result<(), ScheduleError> {
        if self.world.is_some_and(|id| id != world.id) {
            return Err(ScheduleError::ForeignWorld);
        }
        if self.graph.validate(name).is_ok() {
            return Err(ScheduleError::Duplicate(name.into()));
        }
        let function = system.register(world)?;
        self.add_runner(name, Runner::Function(Box::new(function)))?;
        self.world = Some(world.id);
        Ok(())
    }

    /// Set the maximum threads used by a batch, counting the calling thread. The world keeps
    /// threads started under an earlier, higher cap idle.
    pub fn set_workers(&mut self, limit: NonZeroUsize) {
        self.workers = Some(limit);
    }

    /// Supply estimated rows of work for cost outside a system's queries.
    pub fn set_work(&mut self, name: &str, rows: usize) -> Result<(), ScheduleError> {
        let id = self
            .names
            .iter()
            .position(|n| n == name)
            .ok_or_else(|| ScheduleError::Unknown(name.into()))?;
        self.work[id] = rows;
        Ok(())
    }

    /// Install a checked runner and invalidate the compiled plan.
    fn add_runner(&mut self, name: &str, runner: Runner) -> Result<(), ScheduleError> {
        self.graph.declare(name, Some(self.systems.len()))?;
        self.names.push(name.into());
        self.systems.push(runner);
        self.work.push(0);
        self.timings.push(SystemTiming {
            name: name.into(),
            ..Default::default()
        });
        self.batches = None;
        Ok(())
    }

    /// Declare a named group which can carry order constraints and conditions.
    pub fn add_set(&mut self, name: &str) -> Result<(), ScheduleError> {
        self.graph.declare(name, None)?;
        self.batches = None;
        Ok(())
    }

    /// Include an existing system or nested set in an existing set.
    pub fn in_set(&mut self, member: &str, set: &str) -> Result<(), ScheduleError> {
        self.graph.include(member, set)?;
        self.parents
            .entry(member.into())
            .or_default()
            .push(set.into());
        self.batches = None;
        Ok(())
    }

    /// Require the source system or set to finish before the target starts.
    pub fn before(&mut self, source: &str, target: &str) -> Result<(), ScheduleError> {
        self.graph.before(source, target)?;
        self.batches = None;
        Ok(())
    }

    /// Require an existing system or set to follow a named predecessor.
    pub fn after(&mut self, target: &str, source: &str) -> Result<(), ScheduleError> {
        self.before(source, target)
    }

    /// Run the named system or members of the named set only when its condition holds.
    pub fn run_if(
        &mut self,
        name: &str,
        check: impl Fn(&World) -> bool + Send + Sync + 'static,
    ) -> Result<(), ScheduleError> {
        self.graph.validate(name)?;
        self.rules.push(Rule {
            name: name.into(),
            check: Box::new(check),
        });
        self.batches = None;
        Ok(())
    }

    /// Require all of the given mode flags.
    pub fn when(&mut self, name: &str, mask: RunFlags) -> Result<(), ScheduleError> {
        self.run_if(name, move |w| {
            w.resource::<RunFlags>()
                .copied()
                .unwrap_or_default()
                .contains(mask)
        })
    }

    /// Skip this item while any given mode flag is present.
    pub fn unless(&mut self, name: &str, mask: RunFlags) -> Result<(), ScheduleError> {
        self.run_if(name, move |w| {
            !w.resource::<RunFlags>()
                .copied()
                .unwrap_or_default()
                .intersects(mask)
        })
    }

    /// Enable or disable system timing collection.
    pub fn set_profiling(&mut self, enabled: bool) {
        self.profile = enabled;
    }

    /// Measurements in stable registration order.
    pub fn timings(&self) -> &[SystemTiming] {
        &self.timings
    }

    /// Last profiled frame's total command publication duration.
    pub fn apply_time(&self) -> Duration {
        self.apply_time
    }

    /// Compile names, inherited conditions and the publication plan once after edits.
    fn compile(&mut self) -> Result<(), ScheduleError> {
        if self.batches.is_some() {
            return Ok(());
        }
        let batches = self.graph.batches(
            |a, b| self.systems[a].conflicts(&self.systems[b]),
            |i| match &self.systems[i] {
                Runner::Function(f) => f.access.commands || f.access.emits_events,
                Runner::Exclusive(_) => true,
            },
        )?;
        self.conditions = self
            .names
            .iter()
            .map(|name| {
                let mut visited = HashSet::new();
                let mut work = vec![name];
                while let Some(item) = work.pop() {
                    if visited.insert(item)
                        && let Some(parents) = self.parents.get(item)
                    {
                        work.extend(parents);
                    }
                }
                self.rules
                    .iter()
                    .enumerate()
                    .filter_map(|(i, rule)| visited.contains(&rule.name).then_some(i))
                    .collect()
            })
            .collect();
        self.batches = Some(batches);
        Ok(())
    }

    /// Validate world provenance and constraints before performing frame work.
    fn prepare(&mut self, world: &World) -> Result<(), ScheduleError> {
        if self.world.is_some_and(|id| id != world.id) {
            return Err(ScheduleError::ForeignWorld);
        }
        self.compile()?;
        self.world = Some(world.id);
        Ok(())
    }

    /// Run a full frame with a fresh observation tick and event delivery.
    pub fn run(&mut self, world: &mut World) -> Result<(), ScheduleError> {
        self.prepare(world)?;
        world.begin_schedule_frame();
        self.execute(world, true)
    }

    /// Run the same batches and command boundaries on the calling thread.
    pub fn run_sequential(&mut self, world: &mut World) -> Result<(), ScheduleError> {
        self.prepare(world)?;
        world.begin_schedule_frame();
        self.execute(world, false)
    }

    /// Run actions within the current frame without rotating events or signals.
    fn run_nested(&mut self, world: &mut World) -> Result<(), ScheduleError> {
        self.prepare(world)?;
        self.execute(world, true)
    }

    /// Run the compiled batches in their stable order.
    fn execute(&mut self, world: &mut World, parallel: bool) -> Result<(), ScheduleError> {
        if self.profile {
            self.apply_time = Duration::ZERO;
        }
        let cap = if parallel {
            self.workers
                .get_or_insert_with(|| {
                    std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN)
                })
                .get()
        } else {
            1
        };
        // Each batch admits workers from its own selections. The handle outlives a world that an
        // exclusive system replaces, until this frame returns.
        let pool = Arc::clone(&world.workers);
        let batches = self.batches.as_ref().unwrap();
        if batches.len() > 1
            && self.rules.is_empty()
            && self
                .systems
                .iter()
                .all(|r| matches!(r, Runner::Function(f) if f.access.stable_selection()))
        {
            return param::run_pinned(
                &mut self.systems,
                batches,
                &self.work,
                world,
                &pool,
                cap,
                self.profile.then_some(self.timings.as_mut_slice()),
            );
        }
        let origin = world.id;
        let mut pending: Vec<_> = self.systems.iter_mut().map(Some).collect();
        let mut decisions = vec![None; self.rules.len()];
        for batch in batches {
            let active: Vec<_> = batch
                .iter()
                .copied()
                .filter(|&i| {
                    self.conditions[i]
                        .iter()
                        .all(|&r| *decisions[r].get_or_insert_with(|| (self.rules[r].check)(world)))
                })
                .collect();
            if active.is_empty() {
                continue;
            }
            if let Runner::Exclusive(system) = pending[active[0]].as_deref_mut().unwrap() {
                let start = self.profile.then(Instant::now);
                system(world);
                if world.id != origin {
                    return Err(ScheduleError::ForeignWorld);
                }
                if let Some(start) = start {
                    self.timings[active[0]].observe((start.elapsed(), 1));
                }
                continue;
            }
            let mut systems: Vec<_> = active
                .iter()
                .map(|&i| {
                    let Runner::Function(f) = pending[i].take().expect("system scheduled once")
                    else {
                        unreachable!("exclusive batch")
                    };
                    f.as_mut()
                })
                .collect();
            let estimates: Vec<_> = active.iter().map(|&i| self.work[i]).collect();
            let result = catch_unwind(AssertUnwindSafe(|| {
                let times =
                    param::run_batch(&mut systems, world, &pool, cap, &estimates, self.profile)?;
                // The readers sampled the old tick. Later writes, including this batch's
                // deferred commands, belong to their next successful observation.
                if systems
                    .iter()
                    .flat_map(|system| &system.access.queries)
                    .any(|query| !query.stable_selection())
                {
                    world.advance_tick();
                }
                for (&id, time) in active.iter().zip(times) {
                    if let Some(time) = time {
                        self.timings[id].observe(time);
                    }
                }
                let start = self.profile.then(Instant::now);
                for system in &mut systems {
                    system.publish(world)?;
                }
                if let Some(start) = start {
                    self.apply_time += start.elapsed();
                }
                Ok(())
            }));
            match result {
                Ok(Ok(())) => {}
                other => {
                    for system in systems {
                        system.discard();
                    }
                    match other {
                        Ok(err) => return err,
                        Err(panic) => resume_unwind(panic),
                    }
                }
            }
        }
        Ok(())
    }
}
