//! `Transform` (local, `f32`) and `WorldTransform` (world, `f64` translation).

use crate::{Affine3, DVec3, Mat3, Quat, Vec3};
use bytemuck::{Pod, Zeroable};

/// Scale, then rotation, then translation: `p -> translation + rotation * (scale * p)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Transform {
    /// Applied last.
    pub translation: Vec3,
    /// A unit quaternion, applied after the scale.
    pub rotation: Quat,
    /// Per-axis scale, applied first.
    pub scale: Vec3,
}

/// A [`Transform`] whose translation is `f64`, for positions far from the world origin.
///
/// Render and physics code works in `f32` relative to an origin near the camera:
/// [`WorldTransform::relative_to`]. Its layout has padding, so it is not `Pod`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldTransform {
    /// Applied last, in `f64`.
    pub translation: DVec3,
    /// A unit quaternion, applied after the scale.
    pub rotation: Quat,
    /// Per-axis scale, applied first.
    pub scale: Vec3,
}

impl Default for Transform {
    /// The identity.
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Default for WorldTransform {
    /// The identity.
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    /// The identity.
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    /// A translation.
    #[inline]
    pub const fn from_translation(translation: Vec3) -> Self {
        Self {
            translation,
            ..Self::IDENTITY
        }
    }

    /// A rotation.
    #[inline]
    pub const fn from_rotation(rotation: Quat) -> Self {
        Self {
            rotation,
            ..Self::IDENTITY
        }
    }

    /// A scale.
    #[inline]
    pub const fn from_scale(scale: Vec3) -> Self {
        Self {
            scale,
            ..Self::IDENTITY
        }
    }

    /// The same map as an affine transform.
    pub fn to_affine(&self) -> Affine3 {
        let r = Mat3::from_quat(self.rotation);
        Affine3::from_mat3_translation(
            Mat3::from_cols(
                r.x_axis * self.scale.x,
                r.y_axis * self.scale.y,
                r.z_axis * self.scale.z,
            ),
            self.translation,
        )
    }

    /// `p` as a point: `translation + rotation * (scale * p)`.
    #[inline]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.translation + self.rotation * (self.scale * p)
    }

    /// `v` as a direction: `rotation * (scale * v)`.
    #[inline]
    pub fn transform_vector(&self, v: Vec3) -> Vec3 {
        self.rotation * (self.scale * v)
    }

    /// `child` placed in `self`: the child's translation through `self`, the rotations
    /// multiplied and the scales multiplied per axis.
    ///
    /// Exact when `self` has a uniform scale; a non-uniform parent scale with a rotated child
    /// would shear, which a `Transform` cannot hold.
    #[inline]
    pub fn mul_transform(&self, child: &Self) -> Self {
        Self {
            translation: self.transform_point(child.translation),
            rotation: self.rotation * child.rotation,
            scale: self.scale * child.scale,
        }
    }

    /// The inverse map; exact for a uniform scale, as [`Transform::mul_transform`] is.
    pub fn inverse(&self) -> Self {
        let rotation = self.rotation.inverse();
        let scale = Vec3::ONE / self.scale;
        Self {
            translation: (rotation * -self.translation) * scale,
            rotation,
            scale,
        }
    }

    /// The local +X axis in the parent frame (unscaled).
    #[inline]
    pub fn right(&self) -> Vec3 {
        self.rotation * Vec3::RIGHT
    }

    /// The local +Y axis in the parent frame (unscaled).
    #[inline]
    pub fn forward(&self) -> Vec3 {
        self.rotation * Vec3::FORWARD
    }

    /// The local +Z axis in the parent frame (unscaled).
    #[inline]
    pub fn up(&self) -> Vec3 {
        self.rotation * Vec3::UP
    }
}

impl WorldTransform {
    /// The identity.
    pub const IDENTITY: Self = Self {
        translation: DVec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    /// A translation.
    #[inline]
    pub const fn from_translation(translation: DVec3) -> Self {
        Self {
            translation,
            ..Self::IDENTITY
        }
    }

    /// `p` as a point: the rotated and scaled offset in `f32`, added to the translation in
    /// `f64`.
    #[inline]
    pub fn transform_point(&self, p: Vec3) -> DVec3 {
        self.translation + (self.rotation * (self.scale * p)).as_dvec3()
    }

    /// `child` placed in `self`, as [`Transform::mul_transform`] does.
    #[inline]
    pub fn mul_transform(&self, child: &Transform) -> Self {
        Self {
            translation: self.transform_point(child.translation),
            rotation: self.rotation * child.rotation,
            scale: self.scale * child.scale,
        }
    }

    /// The transform relative to `origin`: the translations subtracted in `f64`, then rounded
    /// to `f32`.
    #[inline]
    pub fn relative_to(&self, origin: DVec3) -> Transform {
        Transform {
            translation: (self.translation - origin).as_vec3(),
            rotation: self.rotation,
            scale: self.scale,
        }
    }

    /// [`WorldTransform::relative_to`] as an affine transform.
    #[inline]
    pub fn to_affine_relative(&self, origin: DVec3) -> Affine3 {
        self.relative_to(origin).to_affine()
    }
}
