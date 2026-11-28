//! Serial query regression matrix on the original million-row scene distributions.

mod common;
use common::*;
use std::{hint::black_box, time::Instant};
use tessera_ecs::{Disabled, QueryState, World};

/// Bounds center and radius.
type Bounds = Field<[f32; 4], 3>;
/// Cell index.
type Cell = Field<u32, 4>;
/// Per-axis velocity.
type Velocity = Field<[f32; 3], 5>;
/// Light color and range.
type Light = Field<[f32; 4], 6>;
/// Per-cell physics body index.
type Body = Field<u32, 7>;
/// Script asset index.
type Script = Field<u32, 8>;

/// Independent expected sum for one repetition of the eight queries.
fn expected(specs: &[Spec]) -> f64 {
    specs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let p = s.pose.0;
            let mut sum = f64::from(p[0]) + f64::from(p[7]) + (i / CELL) as f64;
            if s.flags & 1 != 0 {
                sum += f64::from(s.mesh.0[0]) + f64::from(p[7]);
            }
            if s.flags & 2 != 0 {
                sum += 1.0;
            }
            if s.flags & 4 != 0 {
                sum += 10.0 + f64::from(p[1]);
            }
            if s.flags & 8 != 0 {
                sum += (i % CELL) as f64 + f64::from(p[2]);
            }
            if s.flags & 16 != 0 {
                sum += ((i % CELL) % 31) as f64;
            }
            sum
        })
        .sum()
}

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
    let expected = expected(&specs) * 3.0;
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
        w.advance_tick();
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
    println!(
        "layout={} rows={} checksum={checksum}",
        if partitioned { "partitioned" } else { "flat" },
        w.len()
    );
    let mut passed = report(
        "serial_24",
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
    passed &= report("update_one_percent_disabled", reduced, base * 1.03, "ms");
    passed
}

/// Each layout runs in its own process, using the default optimized bench profile.
fn main() {
    let mode = std::env::args().find(|s| s == "flat" || s == "partitioned");
    let passed = if let Some(mode) = mode {
        measure(mode == "partitioned")
    } else {
        let exe = std::env::current_exe().unwrap();
        let mut ok = true;
        for mode in ["flat", "partitioned"] {
            let mut child = std::process::Command::new(&exe);
            child.arg(mode);
            if std::env::args().any(|a| a == "--samples") {
                child.arg("--samples");
            }
            ok &= child.status().unwrap().success();
        }
        ok
    };
    if !passed {
        std::process::exit(1);
    }
}
