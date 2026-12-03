//! `Mat3` and `Mat4`: column-major matrices over column vectors, with the camera projections.

use crate::{Affine3, Quat, Vec3, Vec4, quat};
use bytemuck::{Pod, Zeroable};
use std::ops::Mul;

/// A 3x3 matrix stored as three columns.
///
/// `m * v` transforms `v`; `a * b` applies `b` first.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Mat3 {
    /// First column: the image of +X.
    pub x_axis: Vec3,
    /// Second column: the image of +Y.
    pub y_axis: Vec3,
    /// Third column: the image of +Z.
    pub z_axis: Vec3,
}

/// A 4x4 matrix stored as four columns.
///
/// `m * v` transforms `v`; `a * b` applies `b` first.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Mat4 {
    /// First column: the image of +X.
    pub x_axis: Vec4,
    /// Second column: the image of +Y.
    pub y_axis: Vec4,
    /// Third column: the image of +Z.
    pub z_axis: Vec4,
    /// Fourth column: the image of +W, the translation of an affine matrix.
    pub w_axis: Vec4,
}

impl Default for Mat3 {
    /// The identity.
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Default for Mat4 {
    /// The identity.
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat3 {
    /// Every element zero.
    pub const ZERO: Self = Self::from_cols(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
    /// The identity.
    pub const IDENTITY: Self = Self::from_cols(Vec3::X, Vec3::Y, Vec3::Z);

    /// A matrix from its columns.
    #[inline]
    pub const fn from_cols(x_axis: Vec3, y_axis: Vec3, z_axis: Vec3) -> Self {
        Self {
            x_axis,
            y_axis,
            z_axis,
        }
    }

    /// Column `i`.
    ///
    /// # Panics
    ///
    /// When `i` is greater than 2.
    #[inline]
    pub fn col(&self, i: usize) -> Vec3 {
        match i {
            0 => self.x_axis,
            1 => self.y_axis,
            2 => self.z_axis,
            _ => panic!("Mat3 column {i} out of range"),
        }
    }

    /// The elements column after column.
    #[inline]
    pub fn to_cols_array(&self) -> [f32; 9] {
        bytemuck::cast(*self)
    }

    /// The rotation of a unit quaternion.
    pub fn from_quat(q: Quat) -> Self {
        let (x2, y2, z2) = (q.x + q.x, q.y + q.y, q.z + q.z);
        let (xx, xy, xz) = (q.x * x2, q.x * y2, q.x * z2);
        let (yy, yz, zz) = (q.y * y2, q.y * z2, q.z * z2);
        let (wx, wy, wz) = (q.w * x2, q.w * y2, q.w * z2);
        Self::from_cols(
            Vec3::new(1.0 - (yy + zz), xy + wz, xz - wy),
            Vec3::new(xy - wz, 1.0 - (xx + zz), yz + wx),
            Vec3::new(xz + wy, yz - wx, 1.0 - (xx + yy)),
        )
    }

    /// A scale along each axis.
    #[inline]
    pub const fn from_scale(scale: Vec3) -> Self {
        Self::from_cols(
            Vec3::new(scale.x, 0.0, 0.0),
            Vec3::new(0.0, scale.y, 0.0),
            Vec3::new(0.0, 0.0, scale.z),
        )
    }

    /// A rotation of `angle` radians about the unit vector `axis`.
    #[inline]
    pub fn from_axis_angle(axis: Vec3, angle: f32) -> Self {
        Self::from_quat(Quat::from_axis_angle(axis, angle))
    }

    /// Rows and columns swapped.
    #[inline]
    pub fn transpose(&self) -> Self {
        Self::from_cols(
            Vec3::new(self.x_axis.x, self.y_axis.x, self.z_axis.x),
            Vec3::new(self.x_axis.y, self.y_axis.y, self.z_axis.y),
            Vec3::new(self.x_axis.z, self.y_axis.z, self.z_axis.z),
        )
    }

    /// The determinant: `z_axis . (x_axis x y_axis)`.
    #[inline]
    pub fn determinant(&self) -> f32 {
        self.z_axis.dot(self.x_axis.cross(self.y_axis))
    }

    /// The inverse, or `None` when the determinant is zero or not finite.
    pub fn inverse(&self) -> Option<Self> {
        // The rows of the inverse are the pairwise cross products of the columns over the
        // determinant.
        let r0 = self.y_axis.cross(self.z_axis);
        let r1 = self.z_axis.cross(self.x_axis);
        let r2 = self.x_axis.cross(self.y_axis);
        let det = self.z_axis.dot(r2);
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        Some(Self::from_cols(
            Vec3::new(r0.x, r1.x, r2.x) / det,
            Vec3::new(r0.y, r1.y, r2.y) / det,
            Vec3::new(r0.z, r1.z, r2.z) / det,
        ))
    }
}

impl Mul<Vec3> for Mat3 {
    type Output = Vec3;
    /// `x_axis * v.x + y_axis * v.y + z_axis * v.z`.
    #[inline]
    fn mul(self, v: Vec3) -> Vec3 {
        self.x_axis * v.x + self.y_axis * v.y + self.z_axis * v.z
    }
}

impl Mul for Mat3 {
    type Output = Self;
    /// The matrix that applies `rhs`, then `self`.
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::from_cols(self * rhs.x_axis, self * rhs.y_axis, self * rhs.z_axis)
    }
}

impl Mat4 {
    /// Every element zero.
    pub const ZERO: Self = Self::from_cols(Vec4::ZERO, Vec4::ZERO, Vec4::ZERO, Vec4::ZERO);
    /// The identity.
    pub const IDENTITY: Self = Self::from_cols(Vec4::X, Vec4::Y, Vec4::Z, Vec4::W);

    /// A matrix from its columns.
    #[inline]
    pub const fn from_cols(x_axis: Vec4, y_axis: Vec4, z_axis: Vec4, w_axis: Vec4) -> Self {
        Self {
            x_axis,
            y_axis,
            z_axis,
            w_axis,
        }
    }

    /// Column `i`.
    ///
    /// # Panics
    ///
    /// When `i` is greater than 3.
    #[inline]
    pub fn col(&self, i: usize) -> Vec4 {
        match i {
            0 => self.x_axis,
            1 => self.y_axis,
            2 => self.z_axis,
            3 => self.w_axis,
            _ => panic!("Mat4 column {i} out of range"),
        }
    }

    /// The elements column after column.
    #[inline]
    pub fn to_cols_array(&self) -> [f32; 16] {
        bytemuck::cast(*self)
    }

    /// A translation.
    #[inline]
    pub const fn from_translation(translation: Vec3) -> Self {
        Self::from_cols(Vec4::X, Vec4::Y, Vec4::Z, translation.extend(1.0))
    }

    /// Scale, then rotation, then translation.
    pub fn from_scale_rotation_translation(scale: Vec3, rotation: Quat, translation: Vec3) -> Self {
        let r = Mat3::from_quat(rotation);
        Self::from_cols(
            (r.x_axis * scale.x).extend(0.0),
            (r.y_axis * scale.y).extend(0.0),
            (r.z_axis * scale.z).extend(0.0),
            translation.extend(1.0),
        )
    }

    /// The matrix of an affine transform.
    #[inline]
    pub const fn from_affine(affine: &Affine3) -> Self {
        Self::from_cols(
            affine.matrix3.x_axis.extend(0.0),
            affine.matrix3.y_axis.extend(0.0),
            affine.matrix3.z_axis.extend(0.0),
            affine.translation.extend(1.0),
        )
    }

    /// Rows and columns swapped.
    #[inline]
    pub fn transpose(&self) -> Self {
        let [a, b, c, d] = [self.x_axis, self.y_axis, self.z_axis, self.w_axis];
        Self::from_cols(
            Vec4::new(a.x, b.x, c.x, d.x),
            Vec4::new(a.y, b.y, c.y, d.y),
            Vec4::new(a.z, b.z, c.z, d.z),
            Vec4::new(a.w, b.w, c.w, d.w),
        )
    }

    /// The determinant.
    pub fn determinant(&self) -> f32 {
        let (s, c) = self.minors();
        expand(&s, &c)
    }

    /// The inverse, or `None` when the determinant is zero or not finite.
    pub fn inverse(&self) -> Option<Self> {
        let (s, c) = self.minors();
        let det = expand(&s, &c);
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let [a0, a1, a2, a3] = [self.x_axis, self.y_axis, self.z_axis, self.w_axis];
        // Laplace expansion along the 2x2 minors; `aI.J` is column I, row J, and so is the
        // result's `(I, J)` (the formula commutes with transposition).
        Some(Self::from_cols(
            Vec4::new(
                a1.y * c[5] - a1.z * c[4] + a1.w * c[3],
                -a0.y * c[5] + a0.z * c[4] - a0.w * c[3],
                a3.y * s[5] - a3.z * s[4] + a3.w * s[3],
                -a2.y * s[5] + a2.z * s[4] - a2.w * s[3],
            ) / det,
            Vec4::new(
                -a1.x * c[5] + a1.z * c[2] - a1.w * c[1],
                a0.x * c[5] - a0.z * c[2] + a0.w * c[1],
                -a3.x * s[5] + a3.z * s[2] - a3.w * s[1],
                a2.x * s[5] - a2.z * s[2] + a2.w * s[1],
            ) / det,
            Vec4::new(
                a1.x * c[4] - a1.y * c[2] + a1.w * c[0],
                -a0.x * c[4] + a0.y * c[2] - a0.w * c[0],
                a3.x * s[4] - a3.y * s[2] + a3.w * s[0],
                -a2.x * s[4] + a2.y * s[2] - a2.w * s[0],
            ) / det,
            Vec4::new(
                -a1.x * c[3] + a1.y * c[1] - a1.z * c[0],
                a0.x * c[3] - a0.y * c[1] + a0.z * c[0],
                -a3.x * s[3] + a3.y * s[1] - a3.z * s[0],
                a2.x * s[3] - a2.y * s[1] + a2.z * s[0],
            ) / det,
        ))
    }

    /// `p` as a point (`w = 1`) through an affine matrix; the bottom row is ignored.
    #[inline]
    pub fn transform_point3(&self, p: Vec3) -> Vec3 {
        (self.x_axis * p.x + self.y_axis * p.y + self.z_axis * p.z + self.w_axis).truncate()
    }

    /// `v` as a direction (`w = 0`) through an affine matrix; the bottom row is ignored.
    #[inline]
    pub fn transform_vector3(&self, v: Vec3) -> Vec3 {
        (self.x_axis * v.x + self.y_axis * v.y + self.z_axis * v.z).truncate()
    }

    /// `p` as a point (`w = 1`) through the full matrix, divided by the resulting `w`.
    #[inline]
    pub fn project_point3(&self, p: Vec3) -> Vec3 {
        let r = *self * p.extend(1.0);
        r.truncate() / r.w
    }

    /// A perspective projection with an infinite far plane, from view space (+X right, +Y view
    /// direction, +Z up) to Vulkan clip space (x right, y down, depth in [0, 1]) with reversed
    /// depth: the near plane at view distance `near` maps to depth 1, infinity to depth 0.
    ///
    /// `fov_y` is the full vertical field of view in radians; `aspect` is width over height.
    pub fn perspective_infinite_reverse_z(fov_y: f32, aspect: f32, near: f32) -> Self {
        let f = 1.0 / libm::tanf(fov_y * 0.5);
        Self::from_cols(
            Vec4::new(f / aspect, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            Vec4::new(0.0, -f, 0.0, 0.0),
            Vec4::new(0.0, 0.0, near, 0.0),
        )
    }

    /// An orthographic projection from view space (+X right, +Y view direction, +Z up) to Vulkan
    /// clip space with reversed depth: view x in [`left`, `right`] maps to clip x in [-1, 1],
    /// view z in [`bottom`, `top`] to clip y in [1, -1], view distance `near` to depth 1 and
    /// `far` to depth 0.
    pub fn orthographic_reverse_z(
        left: f32,
        right: f32,
        bottom: f32,
        top: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let width = right - left;
        let height = top - bottom;
        let depth = far - near;
        Self::from_cols(
            Vec4::new(2.0 / width, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, -1.0 / depth, 0.0),
            Vec4::new(0.0, -2.0 / height, 0.0, 0.0),
            Vec4::new(
                -(right + left) / width,
                (top + bottom) / height,
                far / depth,
                1.0,
            ),
        )
    }

    /// The view matrix of a camera at `eye` looking along `forward` with `up` above: the inverse
    /// of the camera's world frame (right, forward, up, eye).
    ///
    /// `forward` and `up` need not be unit length; a zero or parallel pair is handled as
    /// [`Quat::look_to`] handles it.
    pub fn look_to(eye: Vec3, forward: Vec3, up: Vec3) -> Self {
        let (r, f, u) = quat::frame(forward, up);
        Self::from_cols(
            Vec4::new(r.x, f.x, u.x, 0.0),
            Vec4::new(r.y, f.y, u.y, 0.0),
            Vec4::new(r.z, f.z, u.z, 0.0),
            Vec4::new(-r.dot(eye), -f.dot(eye), -u.dot(eye), 1.0),
        )
    }

    /// The six 2x2 minors of the first two columns and of the last two, in the order the
    /// Laplace expansion uses them.
    fn minors(&self) -> ([f32; 6], [f32; 6]) {
        let [a0, a1, a2, a3] = [self.x_axis, self.y_axis, self.z_axis, self.w_axis];
        let s = [
            a0.x * a1.y - a1.x * a0.y,
            a0.x * a1.z - a1.x * a0.z,
            a0.x * a1.w - a1.x * a0.w,
            a0.y * a1.z - a1.y * a0.z,
            a0.y * a1.w - a1.y * a0.w,
            a0.z * a1.w - a1.z * a0.w,
        ];
        let c = [
            a2.x * a3.y - a3.x * a2.y,
            a2.x * a3.z - a3.x * a2.z,
            a2.x * a3.w - a3.x * a2.w,
            a2.y * a3.z - a3.y * a2.z,
            a2.y * a3.w - a3.y * a2.w,
            a2.z * a3.w - a3.z * a2.w,
        ];
        (s, c)
    }
}

/// The determinant from the minors [`Mat4::minors`] returns.
#[inline]
fn expand(s: &[f32; 6], c: &[f32; 6]) -> f32 {
    s[0] * c[5] - s[1] * c[4] + s[2] * c[3] + s[3] * c[2] - s[4] * c[1] + s[5] * c[0]
}

impl Mul<Vec4> for Mat4 {
    type Output = Vec4;
    /// `x_axis * v.x + y_axis * v.y + z_axis * v.z + w_axis * v.w`.
    #[inline]
    fn mul(self, v: Vec4) -> Vec4 {
        self.x_axis * v.x + self.y_axis * v.y + self.z_axis * v.z + self.w_axis * v.w
    }
}

impl Mul for Mat4 {
    type Output = Self;
    /// The matrix that applies `rhs`, then `self`.
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::from_cols(
            self * rhs.x_axis,
            self * rhs.y_axis,
            self * rhs.z_axis,
            self * rhs.w_axis,
        )
    }
}
