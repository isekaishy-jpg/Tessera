//! Deterministic scalar math shared by Tessera crates: vectors, quaternions, matrices,
//! transforms, geometry, curves, quantization and colour.
//!
//! # Conventions
//!
//! - World axes: +X right, +Y forward, +Z up, right-handed, in metres ([`Vec3::RIGHT`],
//!   [`Vec3::FORWARD`], [`Vec3::UP`]). Angles are in radians; a positive rotation is
//!   counterclockwise looking down its axis toward the origin.
//! - Column vectors and column-major storage: `m * v` transforms `v`, and `a * b` (matrices,
//!   quaternions, affine transforms) applies `b` first.
//! - Quaternions are stored x, y, z, w; `q * v` rotates `v`.
//! - Camera view space is the camera's local frame: +X right, +Y view direction, +Z up. The
//!   projections map it to Vulkan clip space: x right, y down, depth in [0, 1], reversed (the
//!   near plane at depth 1).
//!
//! # Determinism
//!
//! Every operation is scalar, evaluated in source order, without fused multiply-add. The
//! transcendental functions come from the pinned [`libm`] crate (re-exported), not from `std`,
//! whose results depend on the platform; `sqrt`, `abs`, `floor`, `ceil`, `round`, `trunc`,
//! `min`, `max`, `copysign` and `clamp` are exact in IEEE 754 and stay. `core/clippy.toml`
//! denies the `std` methods, so every `core/` crate calls `tessera_math::libm` instead.
//!
//! # Layout
//!
//! Every fixed-size type is `#[repr(C)]`, except [`CubicBezier`], which is
//! `#[repr(transparent)]` over its point array; [`ArcLength`] owns its table and has the default
//! representation. Every type without padding or owned memory is `bytemuck::Pod`, so typed byte
//! buffers can carry it. The [`bytemuck`] re-export lets a dependent derive `Pod` with
//! `#[bytemuck(crate = "tessera_math::bytemuck")]` without its own `bytemuck` dependency.

#![forbid(unsafe_code)]

pub use bytemuck;
pub use libm;

mod affine;
mod color;
mod curve;
mod geometry;
mod mat;
mod quantize;
mod quat;
mod transform;
mod vec;

pub use affine::Affine3;
pub use color::{LinearRgba, Srgba8, linear_to_srgb, srgb_to_linear};
pub use curve::{ArcLength, CubicBezier};
pub use geometry::{Aabb, Capsule, Frustum, Obb, Plane, Ray, Segment, Sphere};
pub use mat::{Mat3, Mat4};
pub use quantize::{
    FixedGrid, decode_f16, decode_octahedral, decode_snorm, decode_unorm, encode_f16,
    encode_octahedral, encode_snorm, encode_unorm, pack_octahedral, pack_quat, unpack_octahedral,
    unpack_quat,
};
pub use quat::Quat;
pub use transform::{Transform, WorldTransform};
pub use vec::{DVec3, IVec3, Vec2, Vec3, Vec4};
