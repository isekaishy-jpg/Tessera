//! Serial query regression matrix on the original million-row scene distributions.

use common::*;
use frame::*;
use std::hint::black_box;
use std::process::{Command, ExitCode};
use std::time::Instant;
use tessera_bench::{ms, observe, report};
use tessera_ecs::{Disabled, Entity, QueryState, World};

mod common;

#[path = "common/frame.rs"]
mod frame;

/// Median, preserving the measured observations for the report.
fn median(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

/// Median timings of the same transformation loop for zero and one percent disabled.
fn update(w: &mut World, q: &mut QueryState<(&Pose, &mut Matrix)>) -> (Vec<f64>, usize) {
    let mut times = Vec::new();
    let mut last_count = 0;
    for _ in 0..15 {
        let mut count = 0;
        let start = Instant::now();
        q.each(w, |(p, mut m)| {
            *m = geometry(*p).0;
            count += 1;
        })
        .unwrap();
        times.push(ms(start));
        last_count = black_box(count);
    }
    (times, last_count)
}

/// Execute the serial workload with an independent correctness oracle.
fn measure(partitioned: bool) -> bool {
    let specs = prototypes();
    let expected = expected(&specs).iter().sum::<f64>() * 3.0;
    let mut world = World::new();
    let mut entities = Vec::new();
    for (cell, chunk) in specs.chunks_exact(CELL).enumerate() {
        entities.extend(spawn_cell(&mut world, cell, chunk, partitioned));
    }
    let w = &mut world;
    let mut matrix = QueryState::<(&Pose, &mut Matrix)>::new(w).unwrap();
    let mut integrate = QueryState::<(&mut Pose, &Velocity)>::new(w).unwrap();
    let mut mesh = QueryState::<(&Mesh, &Bounds)>::new(w).unwrap();
    let mut light = QueryState::<(&Light, &Matrix)>::new(w).unwrap();
    let mut body = QueryState::<(&Body, &Pose)>::new(w).unwrap();
    let mut script = QueryState::<&Script>::new(w).unwrap();
    let mut cell = QueryState::<&Cell>::new(w).unwrap();
    let mut bounds = QueryState::<(&Pose, &mut Bounds)>::new(w).unwrap();
    let mut frames = Vec::new();
    let mut checksum = 0.0;
    for _ in 0..12 {
        w.advance_change_tick();
        let start = Instant::now();
        let mut sum = 0.0;
        for _ in 0..3 {
            matrix
                .each(w, |(p, mut m)| {
                    *m = geometry(*p).0;
                    sum += f64::from(m.0[0][3]);
                })
                .unwrap();
            integrate
                .each(w, |(mut p, v)| {
                    for i in 0..3 {
                        p.0[i] += v.0[i] * 0.0;
                    }
                    sum += 1.0;
                })
                .unwrap();
            mesh.each(w, |(m, b)| sum += f64::from(m.0[0]) + f64::from(b.0[3]))
                .unwrap();
            light
                .each(w, |(l, m)| sum += f64::from(l.0[3]) + f64::from(m.0[1][3]))
                .unwrap();
            body.each(w, |(b, p)| sum += f64::from(b.0) + f64::from(p.0[2]))
                .unwrap();
            script.each(w, |s| sum += f64::from(s.0)).unwrap();
            cell.each(w, |c| sum += f64::from(c.0)).unwrap();
            bounds
                .each(w, |(p, mut b)| {
                    *b = geometry(*p).1;
                    sum += f64::from(b.0[3]);
                })
                .unwrap();
        }
        frames.push(ms(start));
        checksum = black_box(sum);
        assert!((sum - expected).abs() <= expected.abs() * 1.0e-12);
    }
    let layout = if partitioned { "partitioned" } else { "flat" };
    println!("layout={layout} rows={} checksum={checksum}", w.len());
    let mut passed = report(
        &format!("{layout}.serial_24"),
        frames,
        if partitioned { 45.6 } else { 36.4 },
        "ms",
    );
    let (full, n) = update(w, &mut matrix);
    assert_eq!(n, entities.len());
    for &e in entities.iter().step_by(100) {
        w.insert(e, Disabled).unwrap();
    }
    let (reduced, n) = update(w, &mut matrix);
    assert_eq!(n, entities.len() - entities.len().div_ceil(100));
    let base = median(&full);
    println!("disabled baseline={base:.3} ms enabled_rows={n}");
    passed &= report(
        &format!("{layout}.update_one_percent_disabled"),
        reduced,
        base * 1.03,
        "ms",
    );
    parallel_update(w, &mut matrix, &entities, layout);
    passed
}

/// Ungated: the gated serial update again through `par_each`, on the same world with 1% disabled,
/// as the baseline for standalone parallel queries. Every value is zeroed first, so the check
/// proves that the parallel calls wrote every enabled row and no disabled one.
fn parallel_update(
    w: &mut World,
    q: &mut QueryState<(&Pose, &mut Matrix)>,
    entities: &[Entity],
    layout: &str,
) {
    const ZERO: [[f32; 4]; 3] = [[0.0; 4]; 3];

    q.each(w, |(_, mut m)| m.0 = ZERO).unwrap();
    for &e in entities.iter().step_by(100) {
        w.get_mut::<Matrix>(e).unwrap().0 = ZERO;
    }
    let mut times = Vec::new();
    for _ in 0..15 {
        let start = Instant::now();
        q.par_each(w, |(p, mut m)| *m = geometry(*p).0).unwrap();
        times.push(ms(start));
    }
    let mut written = 0;
    q.each(w, |(p, m)| {
        assert_eq!(m.0, geometry(*p).0.0);
        written += 1;
    })
    .unwrap();
    assert_eq!(written, entities.len() - entities.len().div_ceil(100));
    for &e in entities.iter().step_by(100) {
        assert_eq!(w.get::<Matrix>(e).unwrap().0, ZERO);
    }
    let warm = times.split_off(1);
    observe(&format!("{layout}.par_each_first"), times, "ms");
    observe(&format!("{layout}.par_each_warm"), warm, "ms");
}

/// Each layout runs in its own process, using the default optimized bench profile.
fn main() -> ExitCode {
    let mode = std::env::args().find(|s| s == "flat" || s == "partitioned");
    let passed = if let Some(mode) = mode {
        measure(mode == "partitioned")
    } else {
        let exe = std::env::current_exe().unwrap();
        let mut ok = true;
        for mode in ["flat", "partitioned"] {
            let mut child = Command::new(&exe);
            child.arg(mode);
            if std::env::args().any(|a| a == "--samples") {
                child.arg("--samples");
            }
            ok &= child.status().unwrap().success();
        }
        ok
    };
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
