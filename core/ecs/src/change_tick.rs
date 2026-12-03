//! Change tracking on a wrapping 32-bit change clock.

/// Observation on one world's wrapping change clock.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChangeTick(u32);

impl ChangeTick {
    /// Oldest age that still participates in comparisons.
    pub const MAX_AGE: u32 = 1 << 30;

    /// Distance between sweeps of stored observation ticks.
    pub const SWEEP_INTERVAL: u32 = 1 << 29;

    /// Restore a clock value (for example, from a rollback snapshot).
    pub const fn from_raw(value: u32) -> Self {
        Self(value)
    }

    /// Clock value for persistence and diagnostics.
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Whether this observation falls after the last run and up to the current tick.
    /// Stored observations and last-run ticks must be clamped at every sweep.
    #[inline]
    pub fn is_newer_than(self, last_run: Self, now: Self) -> bool {
        self.age(now) < last_run.age(now)
    }

    /// Bring an old observation into the representable window at a sweep.
    pub fn clamp(&mut self, now: Self) {
        self.0 = now.0.wrapping_sub(self.age(now));
    }

    /// True when the world should clamp all retained ticks.
    pub fn sweep_due(self) -> bool {
        self.0.is_multiple_of(Self::SWEEP_INTERVAL)
    }

    /// Elapsed ticks, saturated at the maximum tracked age.
    #[inline]
    fn age(self, now: Self) -> u32 {
        now.0.wrapping_sub(self.0).min(Self::MAX_AGE)
    }
}
