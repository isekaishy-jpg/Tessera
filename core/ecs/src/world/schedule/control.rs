//! Fixed simulation steps, run flags and state transition schedules.

use super::{Schedule, ScheduleError, World};
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::BitOr;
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

/// Create a schedule condition that accepts only the supplied state.
pub fn in_state<S: Send + Sync + PartialEq + 'static>(
    expected: S,
) -> impl Fn(&World) -> bool + Send + Sync {
    move |world| {
        world
            .resource::<State<S>>()
            .is_some_and(|s| s.0 == expected)
    }
}

/// Optional enter and exit actions for each state of a typed machine.
pub struct StateMachine<S> {
    /// Actions executed after publishing a new state.
    enter: HashMap<S, Schedule>,
    /// Actions executed while the old state remains visible.
    exit: HashMap<S, Schedule>,
}

impl<S> Default for StateMachine<S> {
    fn default() -> Self {
        Self {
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
        let previous = world.resource::<State<S>>().map(|s| s.0.clone());
        if previous.as_ref() == Some(&next) {
            return Ok(false);
        }
        let mut enter = self.enter.get_mut(&next);
        if let Some(schedule) = enter.as_deref_mut() {
            schedule.prepare(world)?;
        }
        if let Some(exit) = previous.as_ref().and_then(|state| self.exit.get_mut(state)) {
            exit.run_nested(world)?;
        }
        world.insert_resource(State(next));
        if let Some(schedule) = enter {
            schedule.run_nested(world)?;
        }
        Ok(true)
    }
}
