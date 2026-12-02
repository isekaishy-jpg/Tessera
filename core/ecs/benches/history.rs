//! Selected simulation rollback and editor transaction workloads.

use std::process::ExitCode;
use std::time::Instant;
use tessera_ecs::{
    ChildOf, Component, Entity, History, Query, QueryState, Schedule, Shared, World,
};
use timing::{ms, report};

#[path = "common/timing.rs"]
mod timing;

/// The original two simulation columns carry three axes each.
#[derive(Clone, Copy, Component, Debug, PartialEq)]
struct Axes<const N: u8>([f32; 3]);

/// Record the original first eight frames, then exercise the same ring while data change.
fn rollback() -> bool {
    const N: usize = 300_000;

    let mut saves = Vec::new();
    let mut restores = Vec::new();
    let mut changing = Vec::new();
    for _ in 0..9 {
        let mut w = World::new();
        let rows = w
            .spawn_batch((0..N).map(|i| (Axes::<0>([i as f32, 0., 0.]), Axes::<1>([1., 0., 0.]))))
            .unwrap();
        for (i, &e) in rows.iter().enumerate() {
            w.set_shared(e, Shared(i % 3)).unwrap();
        }
        let mut history = History::new(8).unwrap();
        history.track::<Axes<0>>(&mut w).unwrap();
        history.track::<Axes<1>>(&mut w).unwrap();
        let begin = Instant::now();
        for frame in 0..8 {
            history.record(&w, frame).unwrap();
        }
        saves.push(ms(begin) / 8.);
        let mut update = QueryState::<(&mut Axes<0>, &Axes<1>)>::new(&mut w).unwrap();
        update
            .each_slices(&mut w, |(mut ps, vs)| {
                for (p, v) in ps.iter_mut().zip(vs) {
                    p.0[0] += v.0[0];
                }
            })
            .unwrap();
        let begin = Instant::now();
        let report = history.restore(&mut w, 3).unwrap();
        restores.push(ms(begin));
        assert_eq!((report.written, report.skipped), (2 * N, 0));
        let mut cost = 0.;
        for frame in 8..16 {
            update
                .each_slices(&mut w, |(mut ps, vs)| {
                    for (p, v) in ps.iter_mut().zip(vs) {
                        p.0[0] += v.0[0];
                    }
                })
                .unwrap();
            let begin = Instant::now();
            history.record(&w, frame).unwrap();
            cost += ms(begin);
        }
        changing.push(cost / 8.);
        history.restore(&mut w, 10).unwrap();
        for (i, &e) in rows.iter().enumerate() {
            assert_eq!(w.get::<Axes<0>>(e).unwrap().0, [i as f32 + 3., 0., 0.]);
            assert_eq!(w.get::<Axes<1>>(e).unwrap().0, [1., 0., 0.]);
        }
    }
    changing.sort_by(f64::total_cmp);
    println!(
        "moving rollback capture {:.3} ms/frame over eight changed frames",
        changing[4]
    );
    let capture = report("rollback_snapshot_300k", saves, 1.5, "ms");
    report("rollback_restore_300k", restores, 3.7, "ms") && capture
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
