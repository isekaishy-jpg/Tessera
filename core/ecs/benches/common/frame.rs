//! Components and independent oracle shared by the serial and scheduled frame workloads.

use super::common::*;

/// Bounds center and radius.
pub(super) type Bounds = Field<[f32; 4], 3>;
/// Cell index.
pub(super) type Cell = Field<u32, 4>;
/// Per-axis velocity.
pub(super) type Velocity = Field<[f32; 3], 5>;
/// Light color and range.
pub(super) type Light = Field<[f32; 4], 6>;
/// Per-cell physics body index.
pub(super) type Body = Field<u32, 7>;
/// Script asset index.
pub(super) type Script = Field<u32, 8>;

/// Independent sums in system registration order for one pass of each query shape.
pub(super) fn expected(specs: &[Spec]) -> [f64; 8] {
    let mut sums = [0.0; 8];
    for (i, s) in specs.iter().enumerate() {
        let p = s.pose.0;
        sums[0] += f64::from(p[0]);
        sums[7] += f64::from(p[7]);
        if s.flags & 2 != 0 {
            sums[1] += 1.0;
        }
        if s.flags & 1 != 0 {
            sums[2] += f64::from(s.mesh.0[0]) + f64::from(p[7]);
        }
        if s.flags & 4 != 0 {
            sums[3] += 10.0 + f64::from(p[1]);
        }
        if s.flags & 8 != 0 {
            sums[4] += (i % CELL) as f64 + f64::from(p[2]);
        }
        if s.flags & 16 != 0 {
            sums[5] += ((i % CELL) % 31) as f64;
        }
        sums[6] += (i / CELL) as f64;
    }
    sums
}
