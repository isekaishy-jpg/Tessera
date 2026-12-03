//! Selected simulation rollback and editor transaction workloads.

use std::process::ExitCode;
use std::time::Instant;
use tessera_bench::{ms, report};
use tessera_ecs::{
    ChildOf, Component, Entity, History, Query, QueryState, Schedule, Shared, World,
};

/// The original two simulation columns carry three axes each.
#[derive(Clone, Copy, Component, Debug, PartialEq)]
struct Axes<const N: u8>([f32; 3]);

/// Frames retained by every rollback ring.
const RING: u64 = 8;

/// Frames re-recorded by one resimulation, after restoring the frame before them.
const RESIM: u64 = 6;

/// The update every simulated frame applies: each position advances by its velocity.
type Update = QueryState<(&'static mut Axes<0>, &'static Axes<1>)>;

/// Per-world samples of one rollback size, in ms.
#[derive(Default)]
struct Samples {
    /// Mean record of a fresh ring over unchanged data.
    capture: Vec<f64>,
    /// One restore of both columns.
    restore: Vec<f64>,
    /// Mean record of a full ring, evicting its front, after each simulated frame.
    steady: Vec<f64>,
    /// Mean re-record after restoring `RESIM` frames back, truncating the old branch.
    resim: Vec<f64>,
}

/// Advance one simulated frame.
fn step(w: &mut World, update: &mut Update) {
    update
        .each_slices(w, |(mut ps, vs)| {
            for (p, v) in ps.iter_mut().zip(vs) {
                p.0[0] += v.0[0];
            }
        })
        .unwrap();
}

/// Check every row of the restored `frame`, whose positions advanced once per frame after the
/// fresh ring's last frame, `RING - 1`.
fn verify(w: &World, rows: &[Entity], frame: u64) {
    let moved = frame as f32 - (RING - 1) as f32;
    for (i, &e) in rows.iter().enumerate() {
        assert_eq!(w.get::<Axes<0>>(e).unwrap().0, [i as f32 + moved, 0., 0.]);
        assert_eq!(w.get::<Axes<1>>(e).unwrap().0, [1., 0., 0.]);
    }
}

/// Measure a two-column ring of `RING` over `n` rows in three tables in nine fresh worlds: the
/// fresh ring, one restore, `cycles * RING` steady records and `cycles` resimulations. The
/// fresh ring's frames share one buffer per column, so `RING` untimed steady records first
/// replace them with frames of their own.
fn measure(n: usize, cycles: u64) -> Samples {
    let mut samples = Samples::default();
    for _ in 0..9 {
        let mut w = World::new();
        let rows = w
            .spawn_batch((0..n).map(|i| (Axes::<0>([i as f32, 0., 0.]), Axes::<1>([1., 0., 0.]))))
            .unwrap();
        for (i, &e) in rows.iter().enumerate() {
            w.set_shared(e, Shared(i % 3)).unwrap();
        }
        let mut history = History::new(RING as usize).unwrap();
        history.track::<Axes<0>>(&mut w).unwrap();
        history.track::<Axes<1>>(&mut w).unwrap();
        let begin = Instant::now();
        for frame in 0..RING {
            history.record(&w, frame).unwrap();
        }
        samples.capture.push(ms(begin) / RING as f64);
        let mut update = Update::new(&mut w).unwrap();
        step(&mut w, &mut update);
        let begin = Instant::now();
        let restored = history.restore(&mut w, 3).unwrap();
        samples.restore.push(ms(begin));
        assert_eq!((restored.written, restored.skipped), (2 * n, 0));
        let warm = 2 * RING;
        for frame in RING..warm {
            step(&mut w, &mut update);
            history.record(&w, frame).unwrap();
        }
        let last = warm + cycles * RING - 1;
        let mut cost = 0.;
        for frame in warm..=last {
            step(&mut w, &mut update);
            let begin = Instant::now();
            history.record(&w, frame).unwrap();
            cost += ms(begin);
        }
        samples.steady.push(cost / (cycles * RING) as f64);
        history.restore(&mut w, last - 3).unwrap();
        verify(&w, &rows, last - 3);
        let mut cost = 0.;
        for _ in 0..cycles {
            history.restore(&mut w, last - RESIM).unwrap();
            for frame in last - RESIM + 1..=last {
                step(&mut w, &mut update);
                let begin = Instant::now();
                history.record(&w, frame).unwrap();
                cost += ms(begin);
            }
        }
        samples.resim.push(cost / (cycles * RESIM) as f64);
        history.restore(&mut w, last).unwrap();
        verify(&w, &rows, last);
    }
    samples
}

/// Rollback on 300,000 rows (fresh ring, restore, steady and resim records) and steady and resim
/// records on 10,000 rows.
fn rollback() -> bool {
    let large = measure(300_000, 1);
    let small = measure(10_000, 8);
    let micros = |samples: Vec<f64>| samples.into_iter().map(|s| s * 1000.).collect();
    let gates = [
        report("rollback_snapshot_300k", large.capture, 1.5, "ms"),
        report("rollback_restore_300k", large.restore, 3.7, "ms"),
        report("rollback_steady_300k", large.steady, 0.288, "ms"),
        report("rollback_resim_300k", large.resim, 0.348, "ms"),
        report("rollback_steady_10k", micros(small.steady), 4.43, "us"),
        report("rollback_resim_10k", micros(small.resim), 5.24, "us"),
    ];
    gates.iter().all(|&passed| passed)
}

/// An editor row whose snapshots own heap values and a stable runtime handle.
#[derive(Clone, Component)]
struct Npc {
    /// Heap-owned display name.
    name: String,
    /// Current hit points.
    hp: f32,
    /// Navigation path referencing another editor row.
    route: Vec<Entity>,
}

/// Populate the original alternating editor fixture.
fn scene(size: usize) -> (World, Vec<Entity>) {
    let mut w = World::new();
    let mut rows = Vec::with_capacity(size);
    for i in 0..size {
        let e = w.spawn((Axes::<0>([i as f32, 0., 0.]),)).unwrap();
        if i % 2 == 1 {
            let parent = rows[i - 1];
            w.insert(
                e,
                Npc {
                    name: format!("npc{i}"),
                    hp: 10.,
                    route: vec![parent],
                },
            )
            .unwrap();
            w.relate::<ChildOf>(e, parent).unwrap();
        }
        rows.push(e);
    }
    (w, rows)
}

/// Check reversible value edits, ownership and deletion at the original populations.
fn editor() -> bool {
    let mut hundred = Vec::new();
    let mut totals = [[0.; 2]; 3];
    let mut deletion = [0.; 2];
    for _ in 0..11 {
        let (mut w, rows) = scene(10_000);
        for (i, count) in [1, 100, 10_000].into_iter().enumerate() {
            w.begin_undo().unwrap();
            let t = Instant::now();
            for &e in &rows[..count] {
                w.get_mut::<Axes<0>>(e).unwrap().0[0] += 1.;
            }
            totals[i][0] += ms(t) * 1000.;
            assert_eq!(w.end_undo().unwrap(), count);
            let t = Instant::now();
            assert!(w.undo().unwrap());
            let elapsed = ms(t) * 1000.;
            totals[i][1] += elapsed;
            if count == 100 {
                hundred.push(elapsed);
            }
            for (index, &e) in rows[..count].iter().enumerate() {
                assert_eq!(w.get::<Axes<0>>(e).unwrap().0[0], index as f32);
                if index % 2 == 1 {
                    let npc = w.get::<Npc>(e).unwrap();
                    assert_eq!(npc.name, format!("npc{index}"));
                    assert_eq!(npc.hp, 10.);
                    assert_eq!(npc.route.as_slice(), &[rows[index - 1]]);
                }
            }
            assert!(w.redo().unwrap());
            for (index, &e) in rows[..count].iter().enumerate() {
                assert_eq!(w.get::<Axes<0>>(e).unwrap().0[0], index as f32 + 1.);
            }
            assert!(w.undo().unwrap());
            w.clear_undo().unwrap();
        }
        w.begin_undo().unwrap();
        let t = Instant::now();
        for &e in &rows[1000..1100] {
            w.despawn(e);
        }
        deletion[0] += ms(t) * 1000.;
        assert_eq!(w.end_undo().unwrap(), 100);
        let t = Instant::now();
        assert!(w.undo().unwrap());
        deletion[1] += ms(t) * 1000.;
        for i in 1000..1100 {
            assert!(w.contains(rows[i]));
            if i % 2 == 1 {
                assert_eq!(w.target::<ChildOf>(rows[i]), Some(rows[i - 1]));
            }
        }
    }
    for (n, [capture, undo]) in [1, 100, 10_000].into_iter().zip(totals) {
        println!(
            "editor {n} rows average capture {:.2} us, undo {:.2} us",
            capture / 11.,
            undo / 11.
        );
    }
    println!(
        "delete 100 with relations {:.2} us, restore {:.2} us",
        deletion[0] / 11.,
        deletion[1] / 11.
    );
    report("editor_undo_100", hundred, 90., "us")
}

/// Time 24 systems moving 300 rows and verify the completed simulation.
fn profile_run(enabled: bool) -> f64 {
    let (mut w, rows) = scene(300);
    let mut schedule = Schedule::new();
    for i in 0..24 {
        schedule
            .add(
                &mut w,
                &format!("move{i}"),
                |mut query: Query<'_, &mut Axes<0>>| {
                    query.each(|mut p| p.0[0] += 0.001);
                },
            )
            .unwrap();
    }
    schedule.set_profiling(enabled);
    schedule.run(&mut w).unwrap();
    let t = Instant::now();
    for _ in 0..1000 {
        schedule.run(&mut w).unwrap();
    }
    let per_system = t.elapsed().as_secs_f64() * 1e9 / 24_000.;
    let mut expected = 0f32;
    for _ in 0..24 * 1001 {
        expected += 0.001;
    }
    assert_eq!(w.get::<Axes<0>>(rows[0]).unwrap().0[0], expected);
    if enabled {
        assert!(schedule.timings().iter().all(|s| s.runs == 1001));
    }
    per_system
}

/// Measure incremental time with alternating order to reduce clock and warm-up bias.
fn profiling() -> bool {
    let mut samples = Vec::new();
    for round in 0..11 {
        let first = round % 2 == 0;
        let a = profile_run(first);
        let b = profile_run(!first);
        samples.push(if first { a - b } else { b - a });
    }
    report("schedule_profile_overhead", samples, 130., "ns/system/run")
}

/// Run the rollback, editor and profiling workloads; a missed limit fails the run.
fn main() -> ExitCode {
    let rollback_ok = rollback();
    let editor_ok = editor();
    let profile_ok = profiling();
    if rollback_ok && editor_ok && profile_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
