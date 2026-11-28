//! Release regression matrix for ECS storage. Run cargo bench -p tessera-ecs --bench storage.

use std::hint::black_box;
use std::time::Instant;
use tessera_ecs::{Component, Partition, Shared, Storage, World};

mod common;
use common::*;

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
