//! `CubicBezier`: the one cubic curve form; Hermite and Catmull-Rom segments convert to it
//! exactly. `ArcLength` maps distance along a curve to its parameter.

use crate::Vec3;
use bytemuck::{Pod, Zeroable};
use std::ops::{Add, Mul, Sub};

/// Gauss-Legendre abscissae on [-1, 1], five nodes, rounded to `f32` (0.538469310105683 and
/// 0.906179845938664).
const NODES: [f32; 5] = [-0.906_179_85, -0.538_469_3, 0.0, 0.538_469_3, 0.906_179_85];

/// Gauss-Legendre weights matching [`NODES`], rounded to `f32` (0.236926885056189,
/// 0.478628670499366 and 128 / 225).
const WEIGHTS: [f32; 5] = [
    0.236_926_88,
    0.478_628_67,
    128.0 / 225.0,
    0.478_628_67,
    0.236_926_88,
];

/// A cubic Bezier curve over `t` in [0, 1] from `points[0]` to `points[3]`, with `points[1]`
/// and `points[2]` as control points.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CubicBezier<T> {
    /// Start, two control points, end.
    pub points: [T; 4],
}

/// Distance along a curve to curve parameter: a table of cumulative lengths at equal
/// parameter steps.
#[derive(Clone, Debug, PartialEq)]
pub struct ArcLength {
    /// `lengths[i]` is the curve length from `t = 0` to `t = i / (lengths.len() - 1)`.
    lengths: Vec<f32>,
}

impl<T> CubicBezier<T> {
    /// A curve from its four points.
    #[inline]
    pub const fn new(points: [T; 4]) -> Self {
        Self { points }
    }
}

impl<T> CubicBezier<T>
where
    T: Copy + Add<Output = T> + Sub<Output = T> + Mul<f32, Output = T>,
{
    /// The Hermite segment from `p0` with tangent `m0` to `p1` with tangent `m1` (tangents
    /// per unit of `t`).
    #[inline]
    pub fn from_hermite(p0: T, m0: T, p1: T, m1: T) -> Self {
        let third = 1.0 / 3.0;
        Self::new([p0, p0 + m0 * third, p1 - m1 * third, p1])
    }

    /// The uniform Catmull-Rom segment from `p1` to `p2`, with `p0` and `p3` as neighbours.
    #[inline]
    pub fn from_catmull_rom(p0: T, p1: T, p2: T, p3: T) -> Self {
        Self::from_hermite(p1, (p2 - p0) * 0.5, p2, (p3 - p1) * 0.5)
    }

    /// The point at `t`.
    pub fn point(&self, t: f32) -> T {
        let [p0, p1, p2, p3] = self.points;
        let u = 1.0 - t;
        p0 * (u * u * u) + p1 * (3.0 * u * u * t) + p2 * (3.0 * u * t * t) + p3 * (t * t * t)
    }

    /// The derivative with respect to `t` at `t`.
    pub fn derivative(&self, t: f32) -> T {
        let [p0, p1, p2, p3] = self.points;
        let u = 1.0 - t;
        (p1 - p0) * (3.0 * u * u) + (p2 - p1) * (6.0 * u * t) + (p3 - p2) * (3.0 * t * t)
    }
}

impl CubicBezier<Vec3> {
    /// The centripetal Catmull-Rom segment from `p1` to `p2` (Barry-Goldman, alpha 0.5): no
    /// cusps or self-intersections within a segment.
    ///
    /// A knot interval shorter than `1e-4` (coincident points) takes the middle interval's
    /// value, or one when the middle interval is that short itself.
    pub fn from_centripetal_catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3) -> Self {
        /// Knot intervals below this are treated as coincident points.
        const MIN_INTERVAL: f32 = 1e-4;
        // With alpha 0.5 each knot interval is the square root of the chord length.
        let interval = |a: Vec3, b: Vec3| a.distance(b).sqrt();
        let mut d1 = interval(p1, p2);
        if d1 < MIN_INTERVAL {
            d1 = 1.0;
        }
        let mut d0 = interval(p0, p1);
        if d0 < MIN_INTERVAL {
            d0 = d1;
        }
        let mut d2 = interval(p2, p3);
        if d2 < MIN_INTERVAL {
            d2 = d1;
        }
        let m1 = ((p1 - p0) / d0 - (p2 - p0) / (d0 + d1) + (p2 - p1) / d1) * d1;
        let m2 = ((p2 - p1) / d1 - (p3 - p1) / (d1 + d2) + (p3 - p2) / d2) * d1;
        Self::from_hermite(p1, m1, p2, m2)
    }

    /// The curve length: five-node Gauss-Legendre quadrature on each of `segments` equal
    /// parameter steps (at least one).
    pub fn length(&self, segments: u32) -> f32 {
        let segments = segments.max(1);
        (0..segments).map(|i| self.step_length(i, segments)).sum()
    }

    /// The cumulative length table over `segments` equal parameter steps (at least one).
    pub fn arc_length(&self, segments: u32) -> ArcLength {
        let segments = segments.max(1);
        let mut lengths = Vec::with_capacity(segments as usize + 1);
        let mut total = 0.0;
        lengths.push(total);
        for i in 0..segments {
            total += self.step_length(i, segments);
            lengths.push(total);
        }
        ArcLength { lengths }
    }

    /// The length of step `i` of `segments`, by quadrature of the speed.
    fn step_length(&self, i: u32, segments: u32) -> f32 {
        let a = i as f32 / segments as f32;
        let b = (i + 1) as f32 / segments as f32;
        let half = (b - a) * 0.5;
        let mid = (a + b) * 0.5;
        let sum: f32 = NODES
            .iter()
            .zip(WEIGHTS)
            .map(|(&node, weight)| weight * self.derivative(mid + half * node).length())
            .sum();
        sum * half
    }
}

impl ArcLength {
    /// The length of the whole curve.
    #[inline]
    pub fn total(&self) -> f32 {
        self.lengths[self.lengths.len() - 1]
    }

    /// The parameter `t` at distance `s` from the start, `s` clamped to [0, total]: the table
    /// step holding `s`, then linear interpolation inside it. A NaN `s` counts as zero; a table
    /// of a curve with NaN points gives an unspecified `t` without panicking.
    pub fn t_at(&self, s: f32) -> f32 {
        let steps = self.lengths.len() - 1;
        // `max` then `min`, not `f32::clamp`, which panics on a NaN bound.
        let s = s.max(0.0).min(self.total());
        // The first table entry above `s`, kept inside the last step.
        let upper = self.lengths.partition_point(|&l| l <= s).clamp(1, steps);
        let (start, end) = (self.lengths[upper - 1], self.lengths[upper]);
        let local = if end > start {
            (s - start) / (end - start)
        } else {
            0.0
        };
        ((upper - 1) as f32 + local) / steps as f32
    }
}
