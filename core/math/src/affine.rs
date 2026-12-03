//! `Affine3`: a linear map and a translation.

use crate::{Mat3, Vec3};
use bytemuck::{Pod, Zeroable};
use std::ops::Mul;

/// `p -> matrix3 * p + translation`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Affine3 {
    /// The linear part.
    pub matrix3: Mat3,
    /// Added after the linear part.
    pub translation: Vec3,
}

impl Default for Affine3 {
    /// The identity.
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine3 {
    /// The identity.
    pub const IDENTITY: Self = Self::from_mat3_translation(Mat3::IDENTITY, Vec3::ZERO);

    /// An affine transform from its linear part and translation.
    #[inline]
    pub const fn from_mat3_translation(matrix3: Mat3, translation: Vec3) -> Self {
        Self {
            matrix3,
            translation,
        }
    }

    /// `p` as a point: `matrix3 * p + translation`.
    #[inline]
    pub fn transform_point3(&self, p: Vec3) -> Vec3 {
        self.matrix3 * p + self.translation
    }

    /// `v` as a direction: `matrix3 * v`.
    #[inline]
    pub fn transform_vector3(&self, v: Vec3) -> Vec3 {
        self.matrix3 * v
    }

    /// The inverse, or `None` when the linear part is singular.
    pub fn inverse(&self) -> Option<Self> {
        let matrix3 = self.matrix3.inverse()?;
        Some(Self::from_mat3_translation(
            matrix3,
            -(matrix3 * self.translation),
        ))
    }
}

impl Mul for Affine3 {
    type Output = Self;
    /// The transform that applies `rhs`, then `self`.
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::from_mat3_translation(
            self.matrix3 * rhs.matrix3,
            self.matrix3 * rhs.translation + self.translation,
        )
    }
}
