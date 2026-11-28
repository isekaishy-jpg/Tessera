//! Release regression matrix for ECS storage. Run cargo bench -p tessera-ecs --bench storage.

use std::hint::black_box;
use std::time::Instant;
use tessera_ecs::{Component, Entity, Partition, Shared, Storage, World};

/// Number of entities in a measured cell.
const CELL: usize = 10_000;

/// Dense benchmark payload distinguished by both its Rust representation and semantic tag.
#[derive(Clone, Copy)]
struct Field<T, const N: u8>(T);
impl<T: Clone + Send + Sync + 'static, const N: u8> Component for Field<T, N> {}
/// Position, unit quaternion and uniform scale.
type Pose = Field<[f32; 8], 0>;
/// World-space affine matrix.
type Matrix = Field<[[f32; 4]; 3], 1>;
/// Per-entity mesh and material.
type Mesh = Field<[u32; 2], 2>;
/// Measured churn component.
#[derive(Clone)]
struct Effect([u32; 2]);
impl Component for Effect {
    const STORAGE: Storage = Storage::Sparse;
}
/// Bit-backed visibility tag.
#[derive(Clone)]
struct Tagged;
impl Component for Tagged {
    const STORAGE: Storage = Storage::Toggle;
}

/// Deterministic source fixture generated before measuring the world's memory and spawn time.
#[derive(Clone, Copy)]
struct Spec {
    /// Component data used in every shape.
    pose: Pose,
    /// Bit per optional component.
    flags: u8,
    /// Asset reference.
    mesh: Mesh,
}

/// Return the next sample in a repeatable xorshift stream.
fn random(seed: &mut u64) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 32) as u32
}

/// Construct optional-component populations for the reference 100-cell workload.
fn prototypes() -> Vec<Spec> {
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
fn geometry(p: Pose) -> (Matrix, Field<[f32; 4], 3>) {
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
fn spawn_cell(w: &mut World, cell: usize, specs: &[Spec], partitioned: bool) -> Vec<Entity> {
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
fn report(name: &str, mut samples: Vec<f64>, limit: f64, units: &str) -> bool {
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
fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Ask the host for this process's current working set, outside timed operations.
#[cfg(windows)]
fn memory_mib() -> Option<f64> {
    let query = format!("(Get-Process -Id {}).WorkingSet64", std::process::id());
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        std::str::from_utf8(&output.stdout)
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()? as f64
            / 1_048_576.0,
    )
}

/// Working-set comparisons require the Windows reference measurement.
#[cfg(not(windows))]
fn memory_mib() -> Option<f64> {
    None
}

/// Run mixed million-row storage workloads on a freshly constructed world.
fn mixed(specs: &[Spec], partitioned: bool) -> bool {
    let mode = if partitioned { "partitioned" } else { "flat" };
    println!("layout={mode}");
    let mut passed = true;
    let base = memory_mib();
    let mut world = World::new();
    let mut cells = Vec::new();
    let mut times = Vec::new();
    for (cell, chunk) in specs.chunks_exact(CELL).enumerate() {
        let start = Instant::now();
        cells.push(spawn_cell(&mut world, cell, chunk, partitioned));
        times.push(ms(start));
    }
    assert_eq!(world.len(), 1_000_000);
    if let Some(delta) = memory_mib().zip(base).map(|(now, base)| now - base) {
        passed &= report(
            "world_working_set",
            vec![delta],
            if partitioned { 214.0 } else { 171.0 },
            "MiB",
        );
    } else {
        println!("world_working_set unavailable");
        passed = false;
    }
    passed &= report(
        "generic_spawn_10k",
        times,
        if partitioned { 3.2 } else { 2.4 },
        "ms",
    );
    let ids: Vec<_> = cells.iter().flatten().copied().collect();
    // The archived clone fixture snapshots the newly populated scene, before churn collections.
    let mut cloned = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        let copy = world.clone_world().unwrap();
        cloned.push(ms(start));
        assert_eq!(copy.len(), ids.len());
    }
    passed &= report("clone_1m", cloned, 75.0, "ms");
    let mut seed = 41567;
    let mut timings: [Vec<f64>; 6] = Default::default();
    let mut pick = |count: usize| {
        (0..count)
            .map(|_| ids[random(&mut seed) as usize % ids.len()])
            .collect::<Vec<_>>()
    };
    let mut changed = Vec::with_capacity(CELL);
    for _ in 0..20 {
        let picks = pick(CELL);
        let last = world.tick();
        world.advance_tick();
        let start = Instant::now();
        for &e in &picks[..CELL] {
            world.get_mut::<Pose>(e).unwrap().0[0] += 0.25;
        }
        changed.clear();
        world.each_changed::<Pose>(last, |e, _| changed.push(e));
        timings[1].push(ms(start));
        assert_eq!(
            changed.len(),
            picks[..CELL]
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
        );
    }
    for _ in 0..20 {
        let picks = pick(100_000);
        let start = Instant::now();
        let sum: f64 = picks
            .iter()
            .map(|&e| f64::from(world.get::<Pose>(e).unwrap().0[0]))
            .sum();
        timings[0].push(ms(start));
        assert!(black_box(sum) > 0.0);
    }
    for _ in 0..20 {
        let picks = pick(100_000);
        let start = Instant::now();
        for &e in &picks {
            world.insert(e, Tagged).unwrap();
        }
        timings[2].push(ms(start));
        let start = Instant::now();
        for &e in &picks {
            world.remove::<Tagged>(e);
        }
        timings[3].push(ms(start));
    }
    for i in 0..20 {
        let picks = pick(CELL);
        let start = Instant::now();
        for &e in &picks[..CELL] {
            world.insert(e, Effect([i, 10])).unwrap();
        }
        timings[4].push(ms(start));
        assert_eq!(world.get::<Effect>(picks[0]).unwrap().0[0], i);
        let start = Instant::now();
        for &e in &picks[..CELL] {
            world.remove::<Effect>(e);
        }
        timings[5].push(ms(start));
    }
    for ((name, limit), sample) in [
        ("lookup_100k", 3.8),
        ("change_find_10k", if partitioned { 3.6 } else { 2.9 }),
        ("tag_100k", 7.7),
        ("untag_100k", 6.7),
        ("sparse_add_10k", 0.88),
        ("sparse_remove_10k", 0.74),
    ]
    .into_iter()
    .zip(timings)
    {
        passed &= report(name, sample, limit, "ms");
    }
    if partitioned {
        let mut unload = Vec::new();
        for cell in 0..10 {
            let start = Instant::now();
            let n = world.despawn_shared(&Shared(Partition(cell)));
            unload.push(ms(start));
            assert_eq!(n, CELL);
            let cell = cell as usize;
            cells[cell] = spawn_cell(
                &mut world,
                cell,
                &specs[cell * CELL..(cell + 1) * CELL],
                true,
            );
            assert_eq!(world.len(), ids.len());
        }
        passed &= report("unload_cell_10k", unload, 0.10, "ms");
    }
    passed
}

/// Saved unit fixture, including a separately owned string.
#[derive(Clone)]
struct Unit {
    /// Owned name exercises heap ownership during transfer.
    name: String,
    /// Current and maximum health.
    stats: [f32; 2],
    /// Equipment slot identifiers.
    slots: [u32; 4],
    /// Live unit flag.
    alive: bool,
}
impl Component for Unit {}

/// Single-shape operations on fresh worlds.
fn structural(specs: &[Spec]) -> bool {
    let mut timing: [Vec<f64>; 4] = Default::default();
    for _ in 0..10 {
        let mut w = World::new();
        let start = Instant::now();
        for s in &specs[..CELL] {
            let (m, b) = geometry(s.pose);
            w.spawn((s.pose, m, b, Field::<_, 4>(0u32), s.mesh))
                .unwrap();
        }
        timing[0].push(ms(start));
        assert_eq!(w.len(), CELL);
    }
    for _ in 0..7 {
        let mut w = World::new();
        let start = Instant::now();
        let batch = w
            .spawn_batch(
                (0..100_000u32).map(|i| (Field::<_, 4>(i), Field::<_, 7>(i), Field::<_, 8>(i))),
            )
            .unwrap();
        timing[1].push(ms(start));
        assert_eq!(w.get::<Field<u32, 7>>(batch[99999]).unwrap().0, 99999);
    }
    for _ in 0..7 {
        let mut source = World::new();
        let units = source
            .spawn_batch((0..100_000u32).map(|i| {
                (Unit {
                    name: format!("unit {i}"),
                    stats: [i as f32, 100.0],
                    slots: [i, 1, 2, 3],
                    alive: true,
                },)
            }))
            .unwrap();
        let mut play = World::new();
        let start = Instant::now();
        let mut last = None;
        for e in &units[..CELL] {
            last = source
                .move_to(&mut play, std::slice::from_ref(e))
                .unwrap()
                .pop();
        }
        timing[2].push(ms(start));
        assert_eq!(play.len(), CELL);
        let u = play.get::<Unit>(last.unwrap()).unwrap();
        assert!(u.alive && u.slots[0] == 9999 && u.stats[0] == 9999.0 && u.name == "unit 9999");
    }
    for _ in 0..7 {
        let mut section = World::new();
        for chunk in specs.chunks_exact(CELL).take(5) {
            spawn_cell(&mut section, 0, chunk, true);
        }
        let start = Instant::now();
        let n = section.despawn_shared(&Shared(Partition(0)));
        timing[3].push(ms(start));
        assert_eq!(n, 50_000);
    }
    let mut passed = true;
    for ((name, limit), sample) in [
        ("typed5_10k", 0.9),
        ("batch_100k", 7.3),
        ("transfer_10k", 6.0),
        ("section_unload_50k", 8.6),
    ]
    .into_iter()
    .zip(timing)
    {
        passed &= report(name, sample, limit, "ms");
    }
    passed
}

/// Run in separate processes per layout so a previous allocator high-water mark cannot hide memory.
fn main() {
    let mode =
        std::env::args().find(|s| ["flat", "partitioned", "structural"].contains(&s.as_str()));
    if let Some(mode) = mode {
        let specs = prototypes();
        let passed = match mode.as_str() {
            "flat" => mixed(&specs, false),
            "partitioned" => mixed(&specs, true),
            _ => structural(&specs),
        };
        if !passed {
            std::process::exit(1);
        }
    } else {
        let exe = std::env::current_exe().unwrap();
        let mut passed = true;
        for mode in ["flat", "partitioned", "structural"] {
            let mut child = std::process::Command::new(&exe);
            child.arg(mode);
            if std::env::args().any(|arg| arg == "--samples") {
                child.arg("--samples");
            }
            passed &= child.status().unwrap().success();
        }
        if !passed {
            std::process::exit(1);
        }
    }
}
