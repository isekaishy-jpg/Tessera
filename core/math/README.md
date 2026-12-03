# Tessera math

`tessera-math` is the deterministic scalar math every Tessera crate shares. It has no
dependency on reflection, the ECS or scripting. Its only dependencies are `bytemuck` and `libm`,
and it re-exports both.

## Types

| Module | Types and functions |
|---|---|
| vectors | `Vec2`, `Vec3`, `Vec4` (`f32`), `DVec3` (`f64` world positions), `IVec3` (`i32` fixed point) |
| rotations | `Quat` (x, y, z, w; `Default` is the identity) |
| matrices | `Mat3`, `Mat4`; `Mat4::perspective_infinite_reverse_z`, `orthographic_reverse_z`, `look_to` |
| transforms | `Affine3`; `Transform` (scale, rotation, translation); `WorldTransform` (`f64` translation, `relative_to` an origin) |
| geometry | `Aabb`, `Sphere`, `Plane`, `Ray`, `Frustum`, `Obb`, `Segment`, `Capsule` |
| curves | `CubicBezier<T>` (Hermite and Catmull-Rom segments convert to it), `ArcLength` |
| quantization | `encode_unorm`/`decode_unorm` (1 to 24 bits), `encode_snorm`/`decode_snorm` (2 to 24 bits), `encode_octahedral`, `pack_octahedral`, `pack_quat` (smallest three, 2 to 20 bits per component), `FixedGrid`, `encode_f16`/`decode_f16` |
| colour | `LinearRgba`, `Srgba8`, `srgb_to_linear`, `linear_to_srgb` |

`encode`/`decode` convert one value to one integer; `pack`/`unpack` put several values in one
word. Degenerate inputs return `None` (`try_normalize`, `inverse`, `Aabb::from_points`) or have
a documented result (`normalize_or_zero`, `normalize_or_identity`, and `look_to`, which picks a
fixed right axis when `up` is zero or parallel to `forward` and the identity frame for a zero
`forward`).

## Conventions

- World axes: +X right, +Y forward, +Z up, right-handed, metres. `Vec3::RIGHT`, `FORWARD` and
  `UP` name them. Angles are radians. A positive rotation is counterclockwise looking down its
  axis.
- Column vectors and column-major storage. `m * v` transforms `v`. `a * b` applies `b` first,
  for matrices, quaternions and `Affine3`.
- Camera view space is the camera's local frame: +X right, +Y view direction, +Z up. The
  projections map it to Vulkan clip space: x right, y down, depth in [0, 1], reversed (the near
  plane at depth 1). The infinite projection's far plane has a zero normal and passes every
  point.
- `Transform::mul_transform` and `Transform::inverse` are exact only for a uniform scale.

## Determinism

Results are bit-identical on every target and build profile:

- All arithmetic is scalar, evaluated in source order, with no fused multiply-add.
- Transcendental functions come from the pinned `libm` (`tessera_math::libm::sinf`, `sin`, and
  so on), never from `std`, whose results depend on the platform. `sqrt`, `abs`, `floor`,
  `ceil`, `round`, `trunc`, `min`, `max`, `copysign` and `clamp` are exact and stay on `std`.
- `core/clippy.toml` lists the `std` methods that vary by platform (`sin` through `hypot`,
  `powi`, `mul_add`) and `libm::fma`/`fmaf`, which pick a code path from the CPU at run time.
  The workspace denies `disallowed_methods`, so no `core/` crate can call them. A simulation crate
  outside `core/` adds the same list to its layer folder.
- `tests/it/determinism.rs` hashes the bits of a fixed sequence of operations and compares a
  recorded digest.

## Layout

Every fixed-size type is `#[repr(C)]`, except `CubicBezier<T>`, which is `#[repr(transparent)]`
over its point array; `ArcLength` owns its table and has the default representation. Types
without padding or owned memory are `bytemuck::Pod`, so typed byte buffers (GPU uploads, Luau
kernel views) can carry them; `WorldTransform`, `FixedGrid` (padding) and `ArcLength` are not.
`tests/it/layout.rs` pins sizes, alignments and field offsets.

`pub use bytemuck;` makes this crate the one route to `bytemuck` in the workspace. A dependent
derives `Pod` and `Zeroable` with `#[bytemuck(crate = "tessera_math::bytemuck")]` and imports
the casts from `tessera_math::bytemuck`. `pub use libm;` does the same for `libm`.

## Tests

`tests/it/` compares results with glam (a dev-dependency built with `scalar-math`, `libm` and
`f64`). Exact comparisons are used where both crates compute the same expression; elsewhere each
comparison states its error bound. The tests also cover the conventions, edge cases, every
half-float code, every 8-bit sRGB code and the determinism digest.
