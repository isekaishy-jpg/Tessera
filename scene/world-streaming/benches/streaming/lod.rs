//! Distance-tier cadence on shared table slices with independent scalar replay.

use std::time::Instant;
use tessera_bench::{ms, report};
use tessera_ecs::{Component, QueryState, Shared, World};
use tessera_world_streaming::LodPolicy;

/// Three-axis position or velocity column.
#[derive(Clone, Component)]
struct Vector<const ID: usize>([f32; 3]);

/// State for reproducible tier churn.
struct Generator(u64);

impl Generator {
    /// Choose one index using the workload's fixed seed and distribution.
    fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Measure shared table updates and 1% churn separately and check all final positions.
pub(super) fn measure() -> bool {
    const N: usize = 300_000;
    const FRAMES: usize = 64;

    let initial: Vec<usize> = (0..N)
        .map(|i| match i % 10 {
            0 => 0,
            1..=3 => 1,
            _ => 2,
        })
        .collect();
    let mut expected = vec![0f32; N];
    let mut tiers = initial.clone();
    let mut rng = Generator(3);
    for f in 0..FRAMES {
        for (x, &tier) in expected.iter_mut().zip(&tiers) {
            if f.is_multiple_of([1, 4, 16][tier]) {
                *x += 0.016;
            }
        }
        for _ in 0..N / 100 {
            let i = rng.index(N);
            tiers[i] = rng.index(3);
        }
    }
    let policy = LodPolicy::new(&[1, 4, 16], &[(9., 11.), (29., 31.)]).unwrap();
    let mut updates = Vec::new();
    let mut retier = Vec::new();
    for _ in 0..9 {
        let mut w = World::new();
        let rows = w
            .spawn_batch((0..N).map(|_| (Vector::<0>([0.; 3]), Vector::<1>([1., 0., 0.]))))
            .unwrap();
        for (&e, &tier) in rows.iter().zip(&initial) {
            w.set_shared(e, Shared(tier)).unwrap();
        }
        let mut q = QueryState::<(Shared<usize>, &mut Vector<0>, &Vector<1>)>::new(&mut w).unwrap();
        let mut rng = Generator(3);
        let mut update_ms = 0.;
        let mut retier_ms = 0.;
        for frame in 0..FRAMES {
            w.advance_change_tick();
            let start = Instant::now();
            q.each_slices(&mut w, |(tier, mut positions, velocities)| {
                if policy.due(tier.0, frame as u64) {
                    for (p, v) in positions.iter_mut().zip(velocities) {
                        for axis in 0..3 {
                            p.0[axis] += v.0[axis] * 0.016;
                        }
                    }
                }
            })
            .unwrap();
            update_ms += ms(start);
            let start = Instant::now();
            for _ in 0..N / 100 {
                let e = rows[rng.index(N)];
                let distance = [0., 20., 50.][rng.index(3)];
                let previous = w.shared::<usize>(e).unwrap().0;
                let next = policy.tier(previous, distance).unwrap();
                if next != previous {
                    w.set_shared(e, Shared(next)).unwrap();
                }
            }
            retier_ms += ms(start);
        }
        updates.push(update_ms / FRAMES as f64);
        retier.push(retier_ms / FRAMES as f64);
        for (i, &e) in rows.iter().enumerate() {
            assert_eq!(w.get::<Vector<0>>(e).unwrap().0, [expected[i], 0., 0.]);
            assert_eq!(w.shared::<usize>(e).unwrap().0, tiers[i]);
        }
    }
    retier.sort_by(f64::total_cmp);
    println!(
        "LOD 1% reclassification {:.3} ms/frame",
        retier[retier.len() / 2]
    );
    report("lod_bucket_update", updates, 0.16, "ms/frame")
}
