//! Fixed simulation steps, run flags and state transition schedules.

use super::{Schedule, ScheduleError, World};
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::BitOr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// World resource describing active runtime modes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunFlags(u8);

impl RunFlags {
    /// Simulation is paused.
    pub const PAUSED: Self = Self(1);

    /// Editor execution.
    pub const EDITOR: Self = Self(2);

    /// Server execution.
    pub const SERVER: Self = Self(4);

    /// Client execution.
    pub const CLIENT: Self = Self(8);

    /// Execution without a display.
    pub const HEADLESS: Self = Self(16);

    /// Whether all bits in a mask are active.
    pub fn contains(self, mask: Self) -> bool {
        self.0 & mask.0 == mask.0
    }

    /// Whether any bit in a mask is active.
    pub fn intersects(self, mask: Self) -> bool {
        self.0 & mask.0 != 0
    }
}

impl BitOr for RunFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Result of adding wall time to a fixed-step clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepCount {
    /// Number of whole simulation steps to run.
    pub steps: usize,
    /// Fraction of the next step available for render interpolation.
    pub alpha: f64,
}

/// A bounded fixed-step accumulator. Excess whole steps are discarded after a hitch.
pub struct FixedStep {
    /// Positive duration of one simulation update.
    interval: Duration,
    /// Maximum number of updates in one frame.
    cap: usize,
    /// Unconsumed fractional step, in nanoseconds.
    remainder: u128,
}

impl FixedStep {
    /// Construct a clock. Both the interval and the per-frame step cap must be positive.
    pub fn new(interval: Duration, cap: usize) -> Option<Self> {
        if interval.is_zero() || cap == 0 {
            return None;
        }
        Some(Self {
            interval,
            cap,
            remainder: 0,
        })
    }

    /// Consume elapsed time and retain the fractional part for the next call.
    pub fn advance(&mut self, elapsed: Duration) -> StepCount {
        let period = self.interval.as_nanos();
        let available = self.remainder + elapsed.as_nanos();
        self.remainder = available % period;
        StepCount {
            steps: (available / period).min(self.cap as u128) as usize,
            alpha: (self.remainder as f64 / period as f64).min(1.0f64.next_down()),
        }
    }
}

/// Current value of a user-defined state machine, stored as a world resource.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct State<S>(pub S);

/// Phase and owner of the obligation left in this world until its schedules finish.
struct Pending<S> {
    /// State to restore if the application reconciles the partial effects and aborts.
    previous: Option<S>,
    /// Value passed to the original transition.
    target: S,
    /// The exit has completed and must not run again.
    entering: bool,
    /// Identity of the machine with the configured schedules.
    owner: Arc<()>,
    /// Shared with the stack guard so replacing the world cannot strand a live execution flag.
    running: Arc<AtomicBool>,
}

impl<S> Pending<S> {
    /// Error returned when an operation would replace or overlap this transition.
    fn error(&self) -> ScheduleError {
        if self.entering {
            ScheduleError::PendingEntry
        } else {
            ScheduleError::PendingExit
        }
    }
}

/// Releases the executing phase on normal return, error and unwind.
struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Create a schedule condition that accepts only the supplied state.
pub fn in_state<S: Send + Sync + PartialEq + 'static>(
    expected: S,
) -> impl Fn(&World) -> bool + Send + Sync {
    move |world| {
        world
            .resource::<Pending<S>>()
            .is_none_or(|p| p.running.load(Ordering::Acquire))
            && world
                .resource::<State<S>>()
                .is_some_and(|s| s.0 == expected)
    }
}

/// Optional enter and exit actions for each state of a typed machine.
pub struct StateMachine<S> {
    /// A move-stable identity shared with this machine's pending transitions.
    owner: Arc<()>,
    /// Actions executed after publishing a new state.
    enter: HashMap<S, Schedule>,
    /// Actions executed while the old state remains visible.
    exit: HashMap<S, Schedule>,
}

impl<S> Default for StateMachine<S> {
    fn default() -> Self {
        Self {
            owner: Arc::new(()),
            enter: HashMap::new(),
            exit: HashMap::new(),
        }
    }
}

impl<S: Clone + Eq + Hash + Send + Sync + 'static> StateMachine<S> {
    /// Configure the schedule used when entering a value.
    pub fn on_enter(&mut self, state: S) -> &mut Schedule {
        self.enter.entry(state).or_default()
    }

    /// Configure the schedule used before leaving a value.
    pub fn on_exit(&mut self, state: S) -> &mut Schedule {
        self.exit.entry(state).or_default()
    }

    /// Transition once. An absent state has no exit action.
    pub fn transition(&mut self, world: &mut World, next: S) -> Result<bool, ScheduleError> {
        if let Some(pending) = world.resource::<Pending<S>>() {
            return Err(pending.error());
        }
        let previous = world.resource::<State<S>>().map(|s| s.0.clone());
        if previous.as_ref() == Some(&next) {
            return Ok(false);
        }
        if let Some(schedule) = self.enter.get_mut(&next) {
            schedule.prepare(world)?;
        }
        let exit = previous.as_ref().and_then(|state| self.exit.get_mut(state));
        let entering = exit.is_none();
        if let Some(exit) = exit {
            exit.prepare(world)?;
        }
        world.insert_resource(Pending {
            previous,
            target: next,
            entering,
            owner: self.owner.clone(),
            running: Arc::new(AtomicBool::new(false)),
        });
        self.retry(world)
    }

    /// Target of the outstanding transition in this world, including an executing phase.
    pub fn pending<'w>(&self, world: &'w World) -> Option<&'w S> {
        world.resource::<Pending<S>>().map(|p| &p.target)
    }

    /// Replay the outstanding phase from its start, after reconciling any partial effects.
    /// An interrupted entry never replays exit. Only the original machine can retry.
    pub fn retry(&mut self, world: &mut World) -> Result<bool, ScheduleError> {
        let Some(p) = world.resource::<Pending<S>>() else {
            return Ok(false);
        };
        if !Arc::ptr_eq(&p.owner, &self.owner) || p.running.swap(true, Ordering::AcqRel) {
            return Err(p.error());
        }
        let _running = Running(p.running.clone());
        let origin = world.id();
        let next = p.target.clone();
        if !p.entering {
            let previous = p.previous.as_ref().expect("exit has a previous state");
            if let Some(exit) = self.exit.get_mut(previous) {
                exit.run_nested(world)?;
            }
            if world.id() != origin {
                return Err(ScheduleError::ForeignWorld);
            }
            world.resource_mut::<Pending<S>>().unwrap().entering = true;
        }
        let enter = self.enter.get_mut(&next);
        world.insert_resource(State(next));
        if let Some(enter) = enter {
            enter.run_nested(world)?;
        }
        if world.id() != origin {
            return Err(ScheduleError::ForeignWorld);
        }
        world.remove_resource::<Pending<S>>();
        Ok(true)
    }

    /// Restore the previous visible state after the caller reconciles partial effects.
    /// Runs no user schedules. A replacement machine of the same type may recover this world.
    pub fn abort(&mut self, world: &mut World) -> Result<bool, ScheduleError> {
        let Some(p) = world.resource::<Pending<S>>() else {
            return Ok(false);
        };
        if p.running.load(Ordering::Acquire) {
            return Err(p.error());
        }
        if let Some(previous) = p.previous.clone() {
            world.insert_resource(State(previous));
        } else {
            world.remove_resource::<State<S>>();
        }
        world.remove_resource::<Pending<S>>();
        Ok(true)
    }
}
