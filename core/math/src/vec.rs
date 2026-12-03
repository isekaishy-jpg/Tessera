//! Vectors: `Vec2`, `Vec3`, `Vec4` (`f32`), `DVec3` (`f64`) and `IVec3` (`i32`).
//!
//! The component-wise code is written once by [`vector`] and the float-only code by
//! [`float_vector`]; each type adds its own axis constants and conversions.

use bytemuck::{Pod, Zeroable};
use std::ops::{
    Add, AddAssign, Div, DivAssign, Index, IndexMut, Mul, MulAssign, Neg, Sub, SubAssign,
};

/// Left-to-right sum of the given terms: `a + b + c`.
macro_rules! sum {
    ($first:expr $(, $rest:expr)*) => {
        $first $(+ $rest)*
    };
}

/// Component-wise construction, conversion, arithmetic and comparison shared by every vector.
macro_rules! vector {
    ($name:ident, $t:ty, $n:literal, [$($f:ident),+], $zero:literal, $one:literal) => {
        impl $name {
            /// Every component zero.
            pub const ZERO: Self = Self::splat($zero);
            /// Every component one.
            pub const ONE: Self = Self::splat($one);

            /// A vector from its components.
            #[inline]
            pub const fn new($($f: $t),+) -> Self {
                Self { $($f),+ }
            }

            /// Every component set to `v`.
            #[inline]
            pub const fn splat(v: $t) -> Self {
                Self { $($f: v),+ }
            }

            /// A vector from its components in field order.
            #[inline]
            pub const fn from_array(a: [$t; $n]) -> Self {
                let [$($f),+] = a;
                Self { $($f),+ }
            }

            /// The components in field order.
            #[inline]
            pub const fn to_array(self) -> [$t; $n] {
                [$(self.$f),+]
            }

            /// The dot product, summed in field order.
            #[inline]
            pub fn dot(self, rhs: Self) -> $t {
                sum!($(self.$f * rhs.$f),+)
            }

            /// The component-wise minimum.
            #[inline]
            pub fn min(self, rhs: Self) -> Self {
                Self { $($f: self.$f.min(rhs.$f)),+ }
            }

            /// The component-wise maximum.
            #[inline]
            pub fn max(self, rhs: Self) -> Self {
                Self { $($f: self.$f.max(rhs.$f)),+ }
            }

            /// Each component clamped to the matching components of `min` and `max`.
            ///
            /// # Panics
            ///
            /// When a component of `min` is greater than the one of `max` (or either is NaN).
            #[inline]
            pub fn clamp(self, min: Self, max: Self) -> Self {
                Self { $($f: self.$f.clamp(min.$f, max.$f)),+ }
            }

            /// The component-wise absolute value.
            #[inline]
            pub fn abs(self) -> Self {
                Self { $($f: self.$f.abs()),+ }
            }

            /// The sum of the components in field order.
            #[inline]
            pub fn element_sum(self) -> $t {
                sum!($(self.$f),+)
            }
        }

        impl From<[$t; $n]> for $name {
            #[inline]
            fn from(a: [$t; $n]) -> Self {
                Self::from_array(a)
            }
        }

        impl From<$name> for [$t; $n] {
            #[inline]
            fn from(v: $name) -> Self {
                v.to_array()
            }
        }

        impl Add for $name {
            type Output = Self;
            #[inline]
            fn add(self, rhs: Self) -> Self {
                Self { $($f: self.$f + rhs.$f),+ }
            }
        }

        impl Sub for $name {
            type Output = Self;
            #[inline]
            fn sub(self, rhs: Self) -> Self {
                Self { $($f: self.$f - rhs.$f),+ }
            }
        }

        impl Mul for $name {
            type Output = Self;
            #[inline]
            fn mul(self, rhs: Self) -> Self {
                Self { $($f: self.$f * rhs.$f),+ }
            }
        }

        impl Div for $name {
            type Output = Self;
            #[inline]
            fn div(self, rhs: Self) -> Self {
                Self { $($f: self.$f / rhs.$f),+ }
            }
        }

        impl Mul<$t> for $name {
            type Output = Self;
            #[inline]
            fn mul(self, rhs: $t) -> Self {
                Self { $($f: self.$f * rhs),+ }
            }
        }

        impl Mul<$name> for $t {
            type Output = $name;
            #[inline]
            fn mul(self, rhs: $name) -> $name {
                $name { $($f: self * rhs.$f),+ }
            }
        }

        impl Div<$t> for $name {
            type Output = Self;
            #[inline]
            fn div(self, rhs: $t) -> Self {
                Self { $($f: self.$f / rhs),+ }
            }
        }

        impl Div<$name> for $t {
            type Output = $name;
            #[inline]
            fn div(self, rhs: $name) -> $name {
                $name { $($f: self / rhs.$f),+ }
            }
        }

        impl AddAssign for $name {
            #[inline]
            fn add_assign(&mut self, rhs: Self) {
                $(self.$f += rhs.$f;)+
            }
        }

        impl SubAssign for $name {
            #[inline]
            fn sub_assign(&mut self, rhs: Self) {
                $(self.$f -= rhs.$f;)+
            }
        }

        impl MulAssign for $name {
            #[inline]
            fn mul_assign(&mut self, rhs: Self) {
                $(self.$f *= rhs.$f;)+
            }
        }

        impl DivAssign for $name {
            #[inline]
            fn div_assign(&mut self, rhs: Self) {
                $(self.$f /= rhs.$f;)+
            }
        }

        impl MulAssign<$t> for $name {
            #[inline]
            fn mul_assign(&mut self, rhs: $t) {
                $(self.$f *= rhs;)+
            }
        }

        impl DivAssign<$t> for $name {
            #[inline]
            fn div_assign(&mut self, rhs: $t) {
                $(self.$f /= rhs;)+
            }
        }

        impl Neg for $name {
            type Output = Self;
            #[inline]
            fn neg(self) -> Self {
                Self { $($f: -self.$f),+ }
            }
        }

        impl Index<usize> for $name {
            type Output = $t;
            /// The component at `i` in field order.
            ///
            /// # Panics
            ///
            /// When `i` is not below the component count.
            #[inline]
            fn index(&self, i: usize) -> &$t {
                &bytemuck::cast_ref::<Self, [$t; $n]>(self)[i]
            }
        }

        impl IndexMut<usize> for $name {
            /// The component at `i` in field order.
            ///
            /// # Panics
            ///
            /// When `i` is not below the component count.
            #[inline]
            fn index_mut(&mut self, i: usize) -> &mut $t {
                &mut bytemuck::cast_mut::<Self, [$t; $n]>(self)[i]
            }
        }
    };
}

/// Interpolation, length and normalization for the floating-point vectors.
macro_rules! float_vector {
    ($name:ident, $t:ty, [$($f:ident),+]) => {
        impl $name {
            /// `self` at `t = 0`, `rhs` at `t = 1`: `self + (rhs - self) * t`.
            #[inline]
            pub fn lerp(self, rhs: Self, t: $t) -> Self {
                self + (rhs - self) * t
            }

            /// The squared length.
            #[inline]
            pub fn length_squared(self) -> $t {
                self.dot(self)
            }

            /// The length.
            #[inline]
            pub fn length(self) -> $t {
                self.length_squared().sqrt()
            }

            /// The squared distance to `rhs`.
            #[inline]
            pub fn distance_squared(self, rhs: Self) -> $t {
                (self - rhs).length_squared()
            }

            /// The distance to `rhs`.
            #[inline]
            pub fn distance(self, rhs: Self) -> $t {
                (self - rhs).length()
            }

            /// `self` scaled to length one, or `None` when its length is zero or not finite.
            ///
            /// The length is the square root of the squared length: in `f32` a vector shorter
            /// than about 1e-19 normalizes with reduced precision, and one shorter than about
            /// 3e-23 has length zero.
            #[inline]
            pub fn try_normalize(self) -> Option<Self> {
                let length = self.length();
                (length > 0.0 && length.is_finite()).then(|| self / length)
            }

            /// `self` scaled to length one, or zero when its length is zero or not finite.
            #[inline]
            pub fn normalize_or_zero(self) -> Self {
                self.try_normalize().unwrap_or(Self::ZERO)
            }

            /// Whether every component is finite.
            #[inline]
            pub fn is_finite(self) -> bool {
                $(self.$f.is_finite())&&+
            }
        }
    };
}

/// Two `f32` components: texture coordinates and octahedral codes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vec2 {
    /// First component.
    pub x: f32,
    /// Second component.
    pub y: f32,
}

/// Three `f32` components: positions and directions in the world axes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vec3 {
    /// Right.
    pub x: f32,
    /// Forward.
    pub y: f32,
    /// Up.
    pub z: f32,
}

/// Four `f32` components: homogeneous coordinates and [`crate::Mat4`] columns.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vec4 {
    /// First component.
    pub x: f32,
    /// Second component.
    pub y: f32,
    /// Third component.
    pub z: f32,
    /// Fourth component.
    pub w: f32,
}

/// Three `f64` components: world positions beyond `f32` precision.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct DVec3 {
    /// Right.
    pub x: f64,
    /// Forward.
    pub y: f64,
    /// Up.
    pub z: f64,
}

/// Three `i32` components: fixed-point positions.
///
/// Arithmetic behaves as `i32` arithmetic does: overflow panics in debug builds and wraps in
/// release builds, and division truncates toward zero and panics on a zero divisor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Pod, Zeroable)]
pub struct IVec3 {
    /// Right.
    pub x: i32,
    /// Forward.
    pub y: i32,
    /// Up.
    pub z: i32,
}

vector!(Vec2, f32, 2, [x, y], 0.0, 1.0);
vector!(Vec3, f32, 3, [x, y, z], 0.0, 1.0);
vector!(Vec4, f32, 4, [x, y, z, w], 0.0, 1.0);
vector!(DVec3, f64, 3, [x, y, z], 0.0, 1.0);
vector!(IVec3, i32, 3, [x, y, z], 0, 1);
float_vector!(Vec2, f32, [x, y]);
float_vector!(Vec3, f32, [x, y, z]);
float_vector!(Vec4, f32, [x, y, z, w]);
float_vector!(DVec3, f64, [x, y, z]);

impl Vec2 {
    /// +X.
    pub const X: Self = Self::new(1.0, 0.0);
    /// +Y.
    pub const Y: Self = Self::new(0.0, 1.0);
    /// -X.
    pub const NEG_X: Self = Self::new(-1.0, 0.0);
    /// -Y.
    pub const NEG_Y: Self = Self::new(0.0, -1.0);
}

impl Vec3 {
    /// +X.
    pub const X: Self = Self::new(1.0, 0.0, 0.0);
    /// +Y.
    pub const Y: Self = Self::new(0.0, 1.0, 0.0);
    /// +Z.
    pub const Z: Self = Self::new(0.0, 0.0, 1.0);
    /// -X.
    pub const NEG_X: Self = Self::new(-1.0, 0.0, 0.0);
    /// -Y.
    pub const NEG_Y: Self = Self::new(0.0, -1.0, 0.0);
    /// -Z.
    pub const NEG_Z: Self = Self::new(0.0, 0.0, -1.0);
    /// The world's right axis, +X.
    pub const RIGHT: Self = Self::X;
    /// The world's forward axis, +Y.
    pub const FORWARD: Self = Self::Y;
    /// The world's up axis, +Z.
    pub const UP: Self = Self::Z;

    /// The right-handed cross product: `X.cross(Y) == Z`.
    #[inline]
    pub fn cross(self, rhs: Self) -> Self {
        Self::new(
            self.y * rhs.z - self.z * rhs.y,
            self.z * rhs.x - self.x * rhs.z,
            self.x * rhs.y - self.y * rhs.x,
        )
    }

    /// `self` with `w` appended.
    #[inline]
    pub const fn extend(self, w: f32) -> Vec4 {
        Vec4::new(self.x, self.y, self.z, w)
    }

    /// The exact `f64` vector.
    #[inline]
    pub fn as_dvec3(&self) -> DVec3 {
        DVec3::new(f64::from(self.x), f64::from(self.y), f64::from(self.z))
    }
}

impl Vec4 {
    /// +X.
    pub const X: Self = Self::new(1.0, 0.0, 0.0, 0.0);
    /// +Y.
    pub const Y: Self = Self::new(0.0, 1.0, 0.0, 0.0);
    /// +Z.
    pub const Z: Self = Self::new(0.0, 0.0, 1.0, 0.0);
    /// +W.
    pub const W: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    /// -X.
    pub const NEG_X: Self = Self::new(-1.0, 0.0, 0.0, 0.0);
    /// -Y.
    pub const NEG_Y: Self = Self::new(0.0, -1.0, 0.0, 0.0);
    /// -Z.
    pub const NEG_Z: Self = Self::new(0.0, 0.0, -1.0, 0.0);
    /// -W.
    pub const NEG_W: Self = Self::new(0.0, 0.0, 0.0, -1.0);

    /// The first three components.
    #[inline]
    pub const fn truncate(self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
}

impl DVec3 {
    /// +X.
    pub const X: Self = Self::new(1.0, 0.0, 0.0);
    /// +Y.
    pub const Y: Self = Self::new(0.0, 1.0, 0.0);
    /// +Z.
    pub const Z: Self = Self::new(0.0, 0.0, 1.0);
    /// -X.
    pub const NEG_X: Self = Self::new(-1.0, 0.0, 0.0);
    /// -Y.
    pub const NEG_Y: Self = Self::new(0.0, -1.0, 0.0);
    /// -Z.
    pub const NEG_Z: Self = Self::new(0.0, 0.0, -1.0);
    /// The world's right axis, +X.
    pub const RIGHT: Self = Self::X;
    /// The world's forward axis, +Y.
    pub const FORWARD: Self = Self::Y;
    /// The world's up axis, +Z.
    pub const UP: Self = Self::Z;

    /// The right-handed cross product: `X.cross(Y) == Z`.
    #[inline]
    pub fn cross(self, rhs: Self) -> Self {
        Self::new(
            self.y * rhs.z - self.z * rhs.y,
            self.z * rhs.x - self.x * rhs.z,
            self.x * rhs.y - self.y * rhs.x,
        )
    }

    /// Each component rounded to the nearest `f32`.
    #[inline]
    pub fn as_vec3(&self) -> Vec3 {
        Vec3::new(self.x as f32, self.y as f32, self.z as f32)
    }
}

impl IVec3 {
    /// +X.
    pub const X: Self = Self::new(1, 0, 0);
    /// +Y.
    pub const Y: Self = Self::new(0, 1, 0);
    /// +Z.
    pub const Z: Self = Self::new(0, 0, 1);
    /// -X.
    pub const NEG_X: Self = Self::new(-1, 0, 0);
    /// -Y.
    pub const NEG_Y: Self = Self::new(0, -1, 0);
    /// -Z.
    pub const NEG_Z: Self = Self::new(0, 0, -1);

    /// Each component rounded to the nearest `f32`.
    #[inline]
    pub fn as_vec3(&self) -> Vec3 {
        Vec3::new(self.x as f32, self.y as f32, self.z as f32)
    }

    /// The exact `f64` vector.
    #[inline]
    pub fn as_dvec3(&self) -> DVec3 {
        DVec3::new(f64::from(self.x), f64::from(self.y), f64::from(self.z))
    }
}
