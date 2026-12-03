//! Deterministic scene shared by ECS regression workloads.

use tessera_ecs::{Component, Entity, Partition, Shared, World};
use tessera_math::libm::{cosf, sinf};

/// Number of entities in a measured cell.
pub(super) const CELL: usize = 10_000;

/// [`Spec::flags`] bit of a row with a [`Mesh`].
pub(super) const HAS_MESH: u8 = 1;

/// [`Spec::flags`] bit of a row with a [`Velocity`].
pub(super) const HAS_VELOCITY: u8 = 1 << 1;

/// [`Spec::flags`] bit of a row with a [`Light`].
pub(super) const HAS_LIGHT: u8 = 1 << 2;

/// [`Spec::flags`] bit of a row with a [`Body`].
pub(super) const HAS_BODY: u8 = 1 << 3;

/// [`Spec::flags`] bit of a row with a [`Script`].
pub(super) const HAS_SCRIPT: u8 = 1 << 4;

/// Dense benchmark payload distinguished by both its Rust representation and semantic tag.
#[derive(Clone, Copy)]
pub(super) struct Field<T, const N: u8>(pub(super) T);

impl<T: Clone + Send + Sync + 'static, const N: u8> Component for Field<T, N> {}

/// Position, unit quaternion and uniform scale.
pub(super) type Pose = Field<[f32; 8], 0>;

/// World-space affine matrix.
pub(super) type Matrix = Field<[[f32; 4]; 3], 1>;

/// Per-entity mesh and material.
pub(super) type Mesh = Field<[u32; 2], 2>;

/// Bounds center and radius.
pub(super) type Bounds = Field<[f32; 4], 3>;

/// Cell index.
pub(super) type Cell = Field<u32, 4>;

/// Per-axis velocity.
pub(super) type Velocity = Field<[f32; 3], 5>;

/// Light color and range.
pub(super) type Light = Field<[f32; 4], 6>;

/// Per-cell physics body index.
pub(super) type Body = Field<u32, 7>;

/// Script asset index.
pub(super) type Script = Field<u32, 8>;

/// Deterministic source fixture generated before measuring the world's memory and spawn time.
#[derive(Clone, Copy)]
pub(super) struct Spec {
    /// Component data used in every shape.
    pub(super) pose: Pose,
    /// Bit per optional component.
    pub(super) flags: u8,
    /// Asset reference.
    pub(super) mesh: Mesh,
}

/// Return the next sample in a repeatable xorshift stream.
pub(super) fn random(seed: &mut u64) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 32) as u32
}

/// Construct optional-component populations for the reference 100-cell workload.
pub(super) fn prototypes() -> Vec<Spec> {
    let mut seed = 0x91cc_f247_abd0_u64;
    (0..100 * CELL)
        .map(|i| {
            let mut scalar = || random(&mut seed) as f32 / u32::MAX as f32;
            let x = scalar() * 256.0 + (i / CELL % 10) as f32 * 256.0;
            let z = scalar() * 256.0 + (i / CELL / 10) as f32 * 256.0;
            let half = scalar() * 0.5;
            let (sin, cos) = (sinf(half), cosf(half));
            let pose = Field([x, scalar() * 32.0, z, 0.0, sin, 0.0, cos, scalar() + 0.5]);
            let mut flags = 0;
            for (flag, p) in [
                (HAS_MESH, 0.90),
                (HAS_VELOCITY, 0.25),
                (HAS_LIGHT, 0.05),
                (HAS_BODY, 0.20),
                (HAS_SCRIPT, 0.10),
            ] {
                if scalar() < p {
                    flags |= flag;
                }
            }
            Spec {
                pose,
                flags,
                mesh: Field([(i % 97) as u32, (i % 13) as u32]),
            }
        })
        .collect()
}

/// Compute the affine matrix and bounds during spawn, as in the comparison workload.
pub(super) fn geometry(p: Pose) -> (Matrix, Bounds) {
    let [px, py, pz, x, y, z, w, s] = p.0;
    (
        Field([
            [
                s * (1.0 - 2.0 * (y * y + z * z)),
                s * 2.0 * (x * y - z * w),
                s * 2.0 * (x * z + y * w),
                px,
            ],
            [
                s * 2.0 * (x * y + z * w),
                s * (1.0 - 2.0 * (x * x + z * z)),
                s * 2.0 * (y * z - x * w),
                py,
            ],
            [
                s * 2.0 * (x * z - y * w),
                s * 2.0 * (y * z + x * w),
                s * (1.0 - 2.0 * (x * x + y * y)),
                pz,
            ],
        ]),
        Field([px, py, pz, s]),
    )
}

/// Spawn one mixed-shape cell through the generic caller entry point.
pub(super) fn spawn_cell(
    w: &mut World,
    cell: usize,
    specs: &[Spec],
    partitioned: bool,
) -> Vec<Entity> {
    let mut writer = w.dynamic_spawner();
    if partitioned {
        writer.group(Shared(Partition(cell as u64)));
    }
    let pose = writer.key::<Pose>().unwrap();
    let matrix_key = writer.key::<Matrix>().unwrap();
    let cell_key = writer.key::<Cell>().unwrap();
    let bounds_key = writer.key::<Bounds>().unwrap();
    let mesh = writer.key::<Mesh>().unwrap();
    let velocity = writer.key::<Velocity>().unwrap();
    let light = writer.key::<Light>().unwrap();
    let body = writer.key::<Body>().unwrap();
    let script = writer.key::<Script>().unwrap();
    specs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (matrix, bounds) = geometry(s.pose);
            writer.write(pose, s.pose).unwrap();
            writer.write(matrix_key, matrix).unwrap();
            writer.write(cell_key, Field(cell as u32)).unwrap();
            writer.write(bounds_key, bounds).unwrap();
            if s.flags & HAS_MESH != 0 {
                writer.write(mesh, s.mesh).unwrap();
            }
            if s.flags & HAS_VELOCITY != 0 {
                writer.write(velocity, Field([0.1, 0.0, 0.5])).unwrap();
            }
            if s.flags & HAS_LIGHT != 0 {
                writer.write(light, Field([1.0, 0.9, 0.8, 10.0])).unwrap();
            }
            if s.flags & HAS_BODY != 0 {
                writer.write(body, Field(i as u32)).unwrap();
            }
            if s.flags & HAS_SCRIPT != 0 {
                writer.write(script, Field((i % 31) as u32)).unwrap();
            }
            writer.spawn()
        })
        .collect()
}
