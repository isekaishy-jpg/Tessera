//! The independent oracle shared by the serial and scheduled frame workloads.

use super::common::*;

/// Independent sums in system registration order for one pass of each query shape.
pub(super) fn expected(specs: &[Spec]) -> [f64; 8] {
    let mut sums = [0.0; 8];
    for (i, s) in specs.iter().enumerate() {
        let p = s.pose.0;
        sums[0] += f64::from(p[0]);
        sums[7] += f64::from(p[7]);
        if s.flags & HAS_VELOCITY != 0 {
            sums[1] += 1.0;
        }
        if s.flags & HAS_MESH != 0 {
            sums[2] += f64::from(s.mesh.0[0]) + f64::from(p[7]);
        }
        if s.flags & HAS_LIGHT != 0 {
            sums[3] += 10.0 + f64::from(p[1]);
        }
        if s.flags & HAS_BODY != 0 {
            sums[4] += (i % CELL) as f64 + f64::from(p[2]);
        }
        if s.flags & HAS_SCRIPT != 0 {
            sums[5] += ((i % CELL) % 31) as f64;
        }
        sums[6] += (i / CELL) as f64;
    }
    sums
}
