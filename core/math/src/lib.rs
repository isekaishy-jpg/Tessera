//! Plain-data vector and quaternion types shared by Tessera crates.
//!
//! Both types are `#[repr(transparent)]` over their `f32` arrays and implement `bytemuck::Pod`,
//! so typed byte buffers can carry them. The `bytemuck` re-export lets a dependent derive `Pod`
//! with `#[bytemuck(crate = "tessera_math::bytemuck")]` without its own `bytemuck` dependency.

#![forbid(unsafe_code)]

pub use bytemuck;

/// Three single-precision axes.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vec3(pub [f32; 3]);

/// Quaternion components in x, y, z, w order.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Quat(pub [f32; 4]);

impl Default for Quat {
    /// The identity rotation.
    #[inline]
    fn default() -> Self {
        Self([0., 0., 0., 1.])
    }
}
