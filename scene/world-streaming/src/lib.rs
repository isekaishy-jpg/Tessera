//! Simulation cadence and distance hysteresis for shared ECS tiers.

#![forbid(unsafe_code)]

/// Tiers are numbered outward, with zero nearest. Store the selected tier as a shared value.
#[derive(Clone, Debug)]
pub struct LodPolicy {
    /// Update period in frames for every tier.
    periods: Vec<u32>,
    /// Each boundary's inward and outward crossing distances.
    bands: Vec<(f32, f32)>,
}

impl LodPolicy {
    /// Construct ordered, nonoverlapping hysteresis bands and a nonzero period for each tier.
    /// A single period with no bands selects one tier at all distances.
    pub fn new(periods: &[u32], bands: &[(f32, f32)]) -> Option<Self> {
        if periods.len().checked_sub(1) != Some(bands.len()) || periods.contains(&0) {
            return None;
        }
        let mut previous = 0.;
        for &(near, far) in bands {
            if !near.is_finite() || !far.is_finite() || near < previous || far < near {
                return None;
            }
            previous = far;
        }
        Some(Self {
            periods: periods.to_vec(),
            bands: bands.to_vec(),
        })
    }

    /// Select a tier from its previous value. Equality with a threshold retains the current tier.
    /// Invalid tiers, negative distances and nonfinite distances have no selection.
    pub fn tier(&self, current: usize, distance: f32) -> Option<usize> {
        if current >= self.periods.len() || !distance.is_finite() || distance < 0. {
            return None;
        }
        let mut tier = current;
        while tier > 0 && distance < self.bands[tier - 1].0 {
            tier -= 1;
        }
        while tier < self.bands.len() && distance > self.bands[tier].1 {
            tier += 1;
        }
        Some(tier)
    }

    /// Whether this tier's simulation should run on the given frame, starting with frame zero.
    pub fn due(&self, tier: usize, frame: u64) -> bool {
        self.periods
            .get(tier)
            .is_some_and(|period| frame.is_multiple_of(u64::from(*period)))
    }
}
