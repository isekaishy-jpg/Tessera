//! `Quat`: rotations as unit quaternions.

use crate::{Mat3, Vec3};
use bytemuck::{Pod, Zeroable};
use std::f32::consts::PI;
use std::ops::Mul;

/// A rotation stored as quaternion components in x, y, z, w order.
///
/// `q * v` rotates `v`; `a * b` applies `b` first. Rotation methods expect a unit quaternion.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Quat {
    /// Vector part, X.
    pub x: f32,
    /// Vector part, Y.
    pub y: f32,
    /// Vector part, Z.
    pub z: f32,
    /// Scalar part.
    pub w: f32,
}

impl Default for Quat {
    /// The identity rotation.
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl From<[f32; 4]> for Quat {
    #[inline]
    fn from(a: [f32; 4]) -> Self {
        Self::from_array(a)
    }
}

impl From<Quat> for [f32; 4] {
    #[inline]
    fn from(q: Quat) -> Self {
        q.to_array()
    }
}

impl Quat {
    /// No rotation.
    pub const IDENTITY: Self = Self::new(0.0, 0.0, 0.0, 1.0);

    /// A quaternion from its components.
    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    /// A quaternion from `[x, y, z, w]`.
    #[inline]
    pub const fn from_array(a: [f32; 4]) -> Self {
        let [x, y, z, w] = a;
        Self { x, y, z, w }
    }

    /// The components as `[x, y, z, w]`.
    #[inline]
    pub const fn to_array(self) -> [f32; 4] {
        [self.x, self.y, self.z, self.w]
    }

    /// A rotation of `angle` radians about the unit vector `axis`, counterclockwise looking
    /// down the axis.
    #[inline]
    pub fn from_axis_angle(axis: Vec3, angle: f32) -> Self {
        let half = angle * 0.5;
        let (s, c) = (libm::sinf(half), libm::cosf(half));
        Self::new(axis.x * s, axis.y * s, axis.z * s, c)
    }

    /// A rotation of `angle` radians about +X.
    #[inline]
    pub fn from_rotation_x(angle: f32) -> Self {
        let half = angle * 0.5;
        Self::new(libm::sinf(half), 0.0, 0.0, libm::cosf(half))
    }

    /// A rotation of `angle` radians about +Y.
    #[inline]
    pub fn from_rotation_y(angle: f32) -> Self {
        let half = angle * 0.5;
        Self::new(0.0, libm::sinf(half), 0.0, libm::cosf(half))
    }

    /// A rotation of `angle` radians about +Z.
    #[inline]
    pub fn from_rotation_z(angle: f32) -> Self {
        let half = angle * 0.5;
        Self::new(0.0, 0.0, libm::sinf(half), libm::cosf(half))
    }

    /// The shortest rotation taking the unit vector `from` to the unit vector `to`.
    ///
    /// Opposite vectors give a half turn about an axis orthogonal to `from`.
    pub fn from_rotation_arc(from: Vec3, to: Vec3) -> Self {
        /// How close to parallel two unit vectors are treated as the same or opposite.
        const EPSILON: f32 = 1e-6;
        let dot = from.dot(to);
        if dot > 1.0 - EPSILON {
            Self::IDENTITY
        } else if dot < -1.0 + EPSILON {
            Self::from_axis_angle(orthonormal(from), PI)
        } else {
            let c = from.cross(to);
            Self::new(c.x, c.y, c.z, 1.0 + dot).normalize_or_identity()
        }
    }

    /// The rotation that turns local +Y to `forward` and local +Z towards `up`.
    ///
    /// `forward` and `up` need not be unit length. When `up` is zero or parallel to `forward`,
    /// a fixed right axis orthogonal to `forward` is chosen; a zero `forward` gives the
    /// identity.
    pub fn look_to(forward: Vec3, up: Vec3) -> Self {
        let (right, forward, up) = frame(forward, up);
        Self::from_mat3(&Mat3::from_cols(right, forward, up))
    }

    /// The rotation of a pure rotation matrix (orthonormal columns, determinant one).
    pub fn from_mat3(m: &Mat3) -> Self {
        // Shepperd's method: divide by the largest of 4x², 4y², 4z², 4w², chosen without a
        // square root from the diagonal. `mij` is column `i`, row `j`.
        let (m00, m01, m02) = (m.x_axis.x, m.x_axis.y, m.x_axis.z);
        let (m10, m11, m12) = (m.y_axis.x, m.y_axis.y, m.y_axis.z);
        let (m20, m21, m22) = (m.z_axis.x, m.z_axis.y, m.z_axis.z);
        if m22 <= 0.0 {
            let dif10 = m11 - m00;
            let omm22 = 1.0 - m22;
            if dif10 <= 0.0 {
                let four_xsq = omm22 - dif10;
                let inv4x = 0.5 / four_xsq.sqrt();
                Self::new(
                    four_xsq * inv4x,
                    (m01 + m10) * inv4x,
                    (m02 + m20) * inv4x,
                    (m12 - m21) * inv4x,
                )
            } else {
                let four_ysq = omm22 + dif10;
                let inv4y = 0.5 / four_ysq.sqrt();
                Self::new(
                    (m01 + m10) * inv4y,
                    four_ysq * inv4y,
                    (m12 + m21) * inv4y,
                    (m20 - m02) * inv4y,
                )
            }
        } else {
            let sum10 = m11 + m00;
            let opm22 = 1.0 + m22;
            if sum10 <= 0.0 {
                let four_zsq = opm22 - sum10;
                let inv4z = 0.5 / four_zsq.sqrt();
                Self::new(
                    (m02 + m20) * inv4z,
                    (m12 + m21) * inv4z,
                    four_zsq * inv4z,
                    (m01 - m10) * inv4z,
                )
            } else {
                let four_wsq = opm22 + sum10;
                let inv4w = 0.5 / four_wsq.sqrt();
                Self::new(
                    (m12 - m21) * inv4w,
                    (m20 - m02) * inv4w,
                    (m01 - m10) * inv4w,
                    four_wsq * inv4w,
                )
            }
        }
    }

    /// The vector part negated: the inverse of a unit quaternion.
    #[inline]
    pub fn conjugate(self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }

    /// The multiplicative inverse, `conjugate / length_squared`; not finite for zero.
    #[inline]
    pub fn inverse(self) -> Self {
        let n = self.dot(self);
        Self::new(-self.x / n, -self.y / n, -self.z / n, self.w / n)
    }

    /// The four-component dot product.
    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z + self.w * rhs.w
    }

    /// The four-component length.
    #[inline]
    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    /// `self` scaled to length one, or the identity when its length is zero or not finite.
    #[inline]
    pub fn normalize_or_identity(self) -> Self {
        let length = self.length();
        if length > 0.0 && length.is_finite() {
            Self::new(
                self.x / length,
                self.y / length,
                self.z / length,
                self.w / length,
            )
        } else {
            Self::IDENTITY
        }
    }

    /// Spherical interpolation along the shorter arc: `self` at `t = 0`, `end` at `t = 1`.
    ///
    /// Nearly equal rotations fall back to [`Quat::nlerp`], where the arc is too short for the
    /// spherical weights to be accurate.
    pub fn slerp(self, end: Self, t: f32) -> Self {
        /// Above this cosine the two rotations are interpolated linearly.
        const LINEAR: f32 = 0.9995;
        let (end, dot) = self.nearer(end);
        if dot > LINEAR {
            return self.lerp(end, t).normalize_or_identity();
        }
        let theta = libm::acosf(dot);
        let sin = libm::sinf(theta);
        let a = libm::sinf((1.0 - t) * theta) / sin;
        let b = libm::sinf(t * theta) / sin;
        Self::new(
            self.x * a + end.x * b,
            self.y * a + end.y * b,
            self.z * a + end.z * b,
            self.w * a + end.w * b,
        )
    }

    /// Normalized linear interpolation along the shorter arc: `self` at `t = 0`, `end` at
    /// `t = 1`.
    #[inline]
    pub fn nlerp(self, end: Self, t: f32) -> Self {
        let (end, _) = self.nearer(end);
        self.lerp(end, t).normalize_or_identity()
    }

    /// The angle in radians, in `[0, PI]`, of the rotation between two unit quaternions.
    #[inline]
    pub fn angle_between(self, rhs: Self) -> f32 {
        2.0 * libm::acosf(self.dot(rhs).abs().min(1.0))
    }

    /// The unit axis and the angle in radians, in `[0, 2 PI]`, of a unit quaternion; `(X, 0)`
    /// for rotations too small to have a measurable axis.
    pub fn to_axis_angle(self) -> (Vec3, f32) {
        /// Below this vector length the axis is not measurable.
        const EPSILON: f32 = 1e-8;
        let v = Vec3::new(self.x, self.y, self.z);
        let length = v.length();
        if length >= EPSILON {
            (v / length, 2.0 * libm::atan2f(length, self.w))
        } else {
            (Vec3::X, 0.0)
        }
    }

    /// `end`, negated when that puts it on the same hemisphere as `self`, and their dot product.
    #[inline]
    fn nearer(self, end: Self) -> (Self, f32) {
        let dot = self.dot(end);
        if dot < 0.0 {
            (Self::new(-end.x, -end.y, -end.z, -end.w), -dot)
        } else {
            (end, dot)
        }
    }

    /// Component-wise `self + (end - self) * t`.
    #[inline]
    fn lerp(self, end: Self, t: f32) -> Self {
        Self::new(
            self.x + (end.x - self.x) * t,
            self.y + (end.y - self.y) * t,
            self.z + (end.z - self.z) * t,
            self.w + (end.w - self.w) * t,
        )
    }
}

impl Mul for Quat {
    type Output = Self;
    /// The Hamilton product: the rotation that applies `rhs`, then `self`.
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        )
    }
}

impl Mul<Vec3> for Quat {
    type Output = Vec3;
    /// `rhs` rotated by a unit quaternion: `v + w t + u x t` with `t = 2 u x v`.
    #[inline]
    fn mul(self, rhs: Vec3) -> Vec3 {
        let u = Vec3::new(self.x, self.y, self.z);
        let t = u.cross(rhs) * 2.0;
        rhs + t * self.w + u.cross(t)
    }
}

/// The right, forward and up unit axes of a right-handed frame looking along `forward` with
/// `up` above. An `up` that is zero or parallel to `forward` gives the [`orthonormal`] right
/// axis; a zero `forward` gives the world axes.
pub(crate) fn frame(forward: Vec3, up: Vec3) -> (Vec3, Vec3, Vec3) {
    let Some(forward) = forward.try_normalize() else {
        return (Vec3::RIGHT, Vec3::FORWARD, Vec3::UP);
    };
    let right = forward
        .cross(up)
        .try_normalize()
        .unwrap_or_else(|| orthonormal(forward));
    (right, forward, right.cross(forward))
}

/// A unit vector orthogonal to the unit vector `v` (Duff et al., "Building an Orthonormal Basis,
/// Revisited", 2017).
fn orthonormal(v: Vec3) -> Vec3 {
    let sign = 1.0f32.copysign(v.z);
    let a = -1.0 / (sign + v.z);
    let b = v.x * v.y * a;
    Vec3::new(b, sign + v.y * v.y * a, -v.y)
}
