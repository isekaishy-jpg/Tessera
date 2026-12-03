//! `tessera-math` tests: layout, comparisons against glam (the oracle), conventions, edge cases
//! and the determinism digest.

use std::f32::consts::PI;
use tessera_math::{Mat3, Mat4, Quat, Vec3};

mod color;
mod curve;
mod determinism;
mod geometry;
mod layout;
mod mat;
mod quantize;
mod quat;
mod transform;
mod vec;

/// A repeatable xorshift stream of generated inputs.
pub struct Rng(u64);

impl Rng {
    /// A stream from a non-zero seed.
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// The next 32 random bits.
    pub fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as u32
    }

    /// Uniform in [`lo`, `hi`).
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        let unit = (self.next_u32() >> 8) as f32 / 16_777_216.0;
        lo + (hi - lo) * unit
    }

    /// Each component uniform in [`lo`, `hi`).
    pub fn vec3(&mut self, lo: f32, hi: f32) -> Vec3 {
        Vec3::new(self.range(lo, hi), self.range(lo, hi), self.range(lo, hi))
    }

    /// A unit vector, uniform over directions.
    pub fn direction(&mut self) -> Vec3 {
        loop {
            let v = self.vec3(-1.0, 1.0);
            let length = v.length();
            if length > 0.1 && length <= 1.0 {
                return v / length;
            }
        }
    }

    /// A unit quaternion about a random axis by a random angle.
    pub fn rotation(&mut self) -> Quat {
        Quat::from_axis_angle(self.direction(), self.range(-PI, PI))
    }
}

/// Asserts each element of `actual` is within `tolerance` times the larger of one and the
/// expected element's magnitude.
#[track_caller]
pub fn assert_near(actual: &[f32], expected: &[f32], tolerance: f32) {
    assert_eq!(actual.len(), expected.len());
    for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
        let bound = tolerance * e.abs().max(1.0);
        assert!(
            (a - e).abs() <= bound,
            "element {i}: {a} vs {e} (bound {bound})\nactual   {actual:?}\nexpected {expected:?}"
        );
    }
}

/// Asserts two quaternions are the same rotation (`q` or `-q`) within `tolerance` per
/// component.
#[track_caller]
pub fn assert_same_rotation(actual: Quat, expected: Quat, tolerance: f32) {
    let flipped = if actual.dot(expected) < 0.0 {
        actual.to_array().map(|c| -c)
    } else {
        actual.to_array()
    };
    assert_near(&flipped, &expected.to_array(), tolerance);
}

/// The glam vector with the same components.
pub fn g3(v: Vec3) -> glam::Vec3 {
    glam::Vec3::from_array(v.to_array())
}

/// The glam quaternion with the same components.
pub fn gq(q: Quat) -> glam::Quat {
    glam::Quat::from_array(q.to_array())
}

/// The glam matrix with the same columns.
pub fn gm3(m: Mat3) -> glam::Mat3 {
    glam::Mat3::from_cols_array(&m.to_cols_array())
}

/// The glam matrix with the same columns.
pub fn gm4(m: Mat4) -> glam::Mat4 {
    glam::Mat4::from_cols_array(&m.to_cols_array())
}
