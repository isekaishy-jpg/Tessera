# Tessera math

`tessera-math` holds the value types that reflection, the ECS and scripting share without
depending on each other: `Vec3` (three `f32` axes) and `Quat` (x, y, z, w; `Default` is the
identity). Both are `#[repr(transparent)]` and always `bytemuck::Pod`, so typed byte buffers,
such as Luau kernel views, can carry them.

`pub use bytemuck;` makes this crate the one route to `bytemuck` in the workspace. A dependent
derives `Pod` and `Zeroable` with `#[bytemuck(crate = "tessera_math::bytemuck")]` and imports the
casts from `tessera_math::bytemuck`.
