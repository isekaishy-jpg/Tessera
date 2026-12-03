//! Scheduled million-entity frame and observer throughput against the sprint 11 limits.

use common::*;
use frame::*;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tessera_bench::{ms, observe, report};
use tessera_ecs::{On, Query, QueryState, Schedule, World};

mod common;

#[path = "common/frame.rs"]
mod frame;

#[path = "common/game.rs"]
mod game;

/// Rows the seeding system spawns into an empty world.
const SEEDED: usize = 1_000_000;

/// Register the fixture's eight function systems three times, tracking each independent sum.
fn frame(world: &mut World) -> (Schedule, Vec<Arc<AtomicU64>>) {
    let mut schedule = Schedule::new();
    let mut sums = Vec::new();

    macro_rules! system {
        ($rep:ident, $name:ident, $data:ty, $op:expr) => {{
            let slot = Arc::new(AtomicU64::new(0));
            let out = slot.clone();
            sums.push(slot);
            schedule
                .add(
                    world,
                    &format!("{}-{}", stringify!($name), $rep),
                    move |mut q: Query<'_, $data>| {
                        let mut sum = 0.0f64;
                        q.each(|item| sum += ($op)(item));
                        out.store(sum.to_bits(), Ordering::Relaxed);
                    },
                )
                .unwrap();
        }};
    }

    let serial_rows = std::env::args().any(|s| s == "--serial-rows");
    for repetition in 0..3 {
        schedule
            .add(
                world,
                &format!("matrix-{repetition}"),
                move |mut q: Query<'_, (&Pose, &mut Matrix)>| {
                    if serial_rows {
                        q.each(|(p, mut m)| *m = geometry(*p).0);
                    } else {
                        q.par_each(|(p, mut m)| *m = geometry(*p).0);
                    }
                },
            )
            .unwrap();
        schedule
            .add(
                world,
                &format!("integrate-{repetition}"),
                |mut q: Query<'_, (&mut Pose, &Velocity)>| {
                    q.each(|(mut p, v)| {
                        for i in 0..3 {
                            p.0[i] += v.0[i] * 0.0;
                        }
                    });
                },
            )
            .unwrap();
        system!(repetition, mesh, (&Mesh, &Bounds), |(m, b): (
            &Mesh,
            &Bounds
        )| {
            f64::from(m.0[0]) + f64::from(b.0[3])
        });
        system!(repetition, light, (&Light, &Matrix), |(l, m): (
            &Light,
            &Matrix
        )| {
            f64::from(l.0[3]) + f64::from(m.0[1][3])
        });
        system!(repetition, body, (&Body, &Pose), |(b, p): (
            &Body,
            &Pose
        )| {
            f64::from(b.0) + f64::from(p.0[2])
        });
        system!(repetition, script, &Script, |s: &Script| f64::from(s.0));
        system!(repetition, cell, &Cell, |c: &Cell| f64::from(c.0));
        schedule
            .add(
                world,
                &format!("bounds-{repetition}"),
                move |mut q: Query<'_, (&Pose, &mut Bounds)>| {
                    if serial_rows {
                        q.each(|(p, mut b)| *b = geometry(*p).1);
                    } else {
                        q.par_each(|(p, mut b)| *b = geometry(*p).1);
                    }
                },
            )
            .unwrap();
    }
    (schedule, sums)
}

/// Measure the same 100 partition groups and validate every timed frame.
fn million() -> bool {
    let specs = prototypes();
    // The reference schedule reduces the five readers. Validate the three writers separately.
    let reference = expected(&specs);
    let readers = &reference[2..7];
    let mut world = World::new();
    for (cell, chunk) in specs.chunks_exact(CELL).enumerate() {
        spawn_cell(&mut world, cell, chunk, true);
    }
    let (mut schedule, sums) = frame(&mut world);
    let profile = std::env::args().any(|arg| arg == "--profile");
    let serial = std::env::args().any(|arg| arg == "--serial");
    schedule.set_profiling(profile);
    let mut times = Vec::new();
    let mut previous = world.change_tick();
    for i in 0..13 {
        previous = world.change_tick();
        let start = Instant::now();
        if i == 0 || serial {
            schedule.run_sequential(&mut world).unwrap();
        } else {
            schedule.run(&mut world).unwrap();
        }
        let elapsed = ms(start);
        let mut sum = 0.0;
        assert_eq!(sums.len(), readers.len() * 3);
        for (output, &reference) in sums.iter().zip(readers.iter().cycle()) {
            let observed = f64::from_bits(output.load(Ordering::Relaxed));
            assert!((observed - reference).abs() <= reference.abs().max(1.0) * 1e-12);
            sum += observed;
        }
        if i == 0 {
            println!("sequential checksum={sum} cold={elapsed:.3} ms");
        } else {
            times.push(elapsed);
        }
    }
    if profile {
        for s in schedule.timings() {
            println!("{} {:?}", s.name, s.last);
        }
    }
    let mut verified = 0;
    let mut check = QueryState::<(&Pose, &Matrix, &Bounds)>::new(&mut world).unwrap();
    check
        .each(&mut world, |(pose, matrix, bounds)| {
            let expected = geometry(*pose);
            assert_eq!(matrix.0, expected.0.0);
            assert_eq!(bounds.0, expected.1.0);
            verified += 1;
        })
        .unwrap();
    assert_eq!(verified, specs.len());
    let mut written = [0; 3];
    world.each_changed::<Matrix>(previous, |_, _| written[0] += 1);
    world.each_changed::<Bounds>(previous, |_, _| written[1] += 1);
    world.each_changed::<Pose>(previous, |_, _| written[2] += 1);
    assert_eq!(
        written,
        [
            specs.len(),
            specs.len(),
            specs.iter().filter(|s| s.flags & HAS_VELOCITY != 0).count()
        ]
    );
    if serial {
        report("scheduled_24_one_thread", times, 45.6, "ms")
    } else {
        report("scheduled_24", times, 35.2, "ms")
    }
}

/// 10,000 subscribed insertions per measured round, verifying all notifications.
fn observers() -> bool {
    let mut world = World::new();
    let count = Arc::new(AtomicU64::new(0));
    let counter = count.clone();
    world.observe::<Cell>(On::Add, move |_, _| {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    let mut samples = Vec::new();
    for round in 1..=15 {
        let entities: Vec<_> = (0..10_000).map(|_| world.spawn_empty()).collect();
        let start = Instant::now();
        for &e in &entities {
            world.insert::<Cell>(e, Field(round as u32)).unwrap();
        }
        samples.push(ms(start));
        assert_eq!(count.load(Ordering::Relaxed), round * 10_000);
        for e in entities {
            world.despawn(e);
        }
    }
    report("observed_insert_10k", samples, 1.3, "ms")
}

/// Input of the seeding workload.
type Input = Field<f32, 9>;

/// Output of the seeding workload.
type Output = Field<f32, 10>;

/// A dependent square-root chain: compute-bound per row, so the admitted worker count dominates.
fn kernel(x: f32) -> f32 {
    (0..16).fold(x, |a, _| (a * a + 1.0).sqrt())
}

/// Ungated: a frame that seeds 1M rows into an empty world, then runs a compute-bound
/// `par_each` over them, against the same query in the warm frames that follow. The query
/// system's own time comes from profiling, so seeding is not counted.
fn seeding() {
    let mut first = Vec::new();
    let mut warm = Vec::new();
    let mut admitted = Vec::new();
    for _ in 0..5 {
        let mut world = World::new();
        let mut schedule = Schedule::new();
        schedule
            .add(
                &mut world,
                "work",
                |mut q: Query<'_, (&Input, &mut Output)>| {
                    q.par_each(|(input, mut output)| output.0 = kernel(input.0));
                },
            )
            .unwrap();
        schedule
            .add_exclusive("seed", |w: &mut World| {
                if w.is_empty() {
                    w.spawn_batch(
                        (0..SEEDED)
                            .map(|i| -> (Input, Output) { (Field(i as f32 * 1e-6), Field(0.0)) }),
                    )
                    .unwrap();
                }
            })
            .unwrap();
        schedule.before("seed", "work").unwrap();
        schedule.set_profiling(true);
        for frame in 0..11 {
            schedule.run(&mut world).unwrap();
            let work = schedule
                .timings()
                .iter()
                .find(|t| t.name == "work")
                .unwrap();
            let elapsed = work.last.as_secs_f64() * 1000.0;
            if frame == 0 {
                first.push(elapsed);
                admitted.push(work.workers);
            } else {
                warm.push(elapsed);
            }
        }
        assert_eq!(world.len(), SEEDED);
        let mut rows = 0;
        let mut check = QueryState::<(&Input, &Output)>::new(&mut world).unwrap();
        check
            .each(&mut world, |(input, output)| {
                if rows % 997 == 0 {
                    assert_eq!(output.0, kernel(input.0));
                }
                rows += 1;
            })
            .unwrap();
        assert_eq!(rows, SEEDED);
    }
    observe("seeding.query_first", first, "ms");
    observe("seeding.query_warm", warm, "ms");
    // Threads admitted to the first frame's query from the rows seeded before it.
    println!("seeding.first_workers {admitted:?}");
}

/// Run the workload named on the command line, or every workload.
fn main() -> ExitCode {
    let mut pass = true;
    let mode = std::env::args().find(|a| {
        matches!(
            a.as_str(),
            "million" | "observers" | "game-small" | "game-large" | "seeding"
        )
    });
    if mode.is_none() || mode.as_deref() == Some("million") {
        pass &= million();
    }
    if mode.is_none() || mode.as_deref() == Some("observers") {
        pass &= observers();
    }
    if mode.is_none() || mode.as_deref() == Some("seeding") {
        seeding();
    }
    for (name, count) in [("game-small", 2000), ("game-large", 20_000)] {
        if mode.is_none() || mode.as_deref() == Some(name) {
            pass &= game::measure(count);
        }
    }
    if pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
