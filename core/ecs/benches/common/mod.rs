//! Deterministic scene shared by ECS regression workloads.

use std::time::Instant;
use tessera_ecs::{Component, Entity, Partition, Shared, World};

/// Number of entities in a measured cell.
pub(super) const CELL: usize = 10_000;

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
            let (sin, cos) = (scalar() * 0.5).sin_cos();
            let pose = Field([x, scalar() * 32.0, z, 0.0, sin, 0.0, cos, scalar() + 0.5]);
            let mut flags = 0;
            for (bit, p) in [0.90, 0.25, 0.05, 0.20, 0.10].into_iter().enumerate() {
                if scalar() < p {
                    flags |= 1 << bit;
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
pub(super) fn geometry(p: Pose) -> (Matrix, Field<[f32; 4], 3>) {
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
    let cell_key = writer.key::<Field<u32, 4>>().unwrap();
    let bounds_key = writer.key::<Field<[f32; 4], 3>>().unwrap();
    let mesh = writer.key::<Mesh>().unwrap();
    let velocity = writer.key::<Field<[f32; 3], 5>>().unwrap();
    let light = writer.key::<Field<[f32; 4], 6>>().unwrap();
    let body = writer.key::<Field<u32, 7>>().unwrap();
    let script = writer.key::<Field<u32, 8>>().unwrap();
    specs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (matrix, bounds) = geometry(s.pose);
            writer.write(pose, s.pose).unwrap();
            writer.write(matrix_key, matrix).unwrap();
            writer.write(cell_key, Field::<_, 4>(cell as u32)).unwrap();
            writer.write(bounds_key, bounds).unwrap();
            if s.flags & 1 != 0 {
                writer.write(mesh, s.mesh).unwrap();
            }
            if s.flags & 2 != 0 {
                writer
                    .write(velocity, Field::<_, 5>([0.1f32, 0.0, 0.5]))
                    .unwrap();
            }
            if s.flags & 4 != 0 {
                writer
                    .write(light, Field::<_, 6>([1.0f32, 0.9, 0.8, 10.0]))
                    .unwrap();
            }
            if s.flags & 8 != 0 {
                writer.write(body, Field::<_, 7>(i as u32)).unwrap();
            }
            if s.flags & 16 != 0 {
                writer
                    .write(script, Field::<_, 8>((i % 31) as u32))
                    .unwrap();
            }
            writer.spawn()
        })
        .collect()
}

/// Median and range printed beside the unmodified acceptance cap.
pub(super) fn report(name: &str, mut samples: Vec<f64>, limit: f64, units: &str) -> bool {
    if std::env::args().any(|arg| arg == "--samples") {
        println!("{name} samples ({units}) {samples:.4?}");
    }
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    println!(
        "{name} median={median:.3} {units} max_allowed={limit:.3} n={} range={:.3}..{:.3} {}",
        samples.len(),
        samples[0],
        samples[samples.len() - 1],
        if median <= limit { "PASS" } else { "MISS" }
    );
    median <= limit
}

/// Milliseconds elapsed since the given instant.
pub(super) fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}
