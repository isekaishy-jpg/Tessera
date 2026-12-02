//! Directed graph, hierarchy and prefab release workloads. Each checks an independent result.

use std::fmt::Debug;
use std::hint::black_box;
use std::process::{Command, ExitCode};
use std::time::Instant;
use tessera_ecs::{ChildOf, Component, Entity, Inherit, QueryState, Relation, Targets, World};
use timing::{ms, report};

#[path = "common/memory.rs"]
mod memory;

#[path = "common/timing.rs"]
mod timing;

/// Number of actors, deep hierarchy nodes or prefab instances.
const N: usize = 100_000;

/// Deterministic independent selections for each scene.
struct Picks(u64);

impl Picks {
    /// Next bounded index.
    fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    /// Earlier node with a bias away from a single flat root.
    fn parent(&mut self, child: usize) -> usize {
        child / 8 + self.index(child - child / 8)
    }
}

/// Locals use the dimensionality of the particular benchmark.
#[derive(Clone, Copy)]
struct Local<const D: usize>([f32; D]);

impl<const D: usize> Component for Local<D> {}

/// Output of hierarchy propagation.
#[derive(Clone, Copy)]
struct Global<const D: usize>([f32; D]);

impl<const D: usize> Component for Global<D> {}

/// Gameplay payloads on the five-component prefab.
#[derive(Clone)]
struct Field<T, const TAG: u8>(T);

impl<T: Clone + Send + Sync + 'static, const TAG: u8> Component for Field<T, TAG> {}

/// Hit points, the payload instances override.
type Health = Field<f32, 0>;

/// Character level.
type Level = Field<u32, 1>;

/// Equipped item indices.
type Loadout = Field<[u32; 2], 2>;

/// Inherited attribute block.
type Attributes = Field<[f32; 8], 3>;

/// A many-target component.
enum Likes {}

impl Relation for Likes {}

/// Time repeated operations with a checked observable result.
fn samples<T: PartialEq + Debug>(n: usize, expected: T, mut run: impl FnMut() -> T) -> Vec<f64> {
    (0..n)
        .map(|_| {
            let begin = Instant::now();
            let result = black_box(run());
            let elapsed = ms(begin);
            assert_eq!(result, expected);
            elapsed
        })
        .collect()
}

/// Generate and independently verify all forward edges, reverse picks and surviving pair counts.
fn graph() -> bool {
    let mut builds = Vec::new();
    let mut reads = Vec::new();
    let mut reverse = Vec::new();
    let mut clean = Vec::new();
    for _ in 0..5 {
        let mut w = World::new();
        let ids: Vec<_> = (0..N)
            .map(|i| w.spawn((Local([i as f32, 0.]),)).unwrap())
            .collect();
        let mut rng = Picks(5);
        let begin = Instant::now();
        for (i, &e) in ids.iter().enumerate() {
            for _ in 0..3 {
                let t = rng.index(N);
                let t = if t == i { (i + 1) % N } else { t };
                w.relate::<Likes>(e, ids[t]).unwrap();
            }
        }
        builds.push(ms(begin));
        let mut oracle = Picks(5);
        let mut edges = Vec::with_capacity(N);
        let mut counts = vec![0; N];
        let mut total = 0;
        for (i, &e) in ids.iter().enumerate() {
            let mut list = Vec::with_capacity(3);
            for _ in 0..3 {
                let t = oracle.index(N);
                let t = if t == i { (i + 1) % N } else { t };
                if !list.contains(&t) {
                    list.push(t);
                    counts[t] += 1;
                    total += 1;
                }
            }
            assert!(w.targets::<Likes>(e).eq(list.iter().map(|&t| ids[t])));
            edges.push(list);
        }
        let mut q = QueryState::<(Entity, &Targets<Likes>)>::new(&mut w).unwrap();
        let tally = |w: &mut World, q: &mut QueryState<(Entity, &Targets<Likes>)>| {
            let mut sum = 0;
            q.each(w, |(_, t)| sum += t.len()).unwrap();
            sum
        };
        reads.extend(samples(11, total, || tally(&mut w, &mut q)));
        let indices: Vec<_> = (0..10_000).map(|_| rng.index(N)).collect();
        let wanted: usize = indices.iter().map(|&t| counts[t]).sum();
        let picks: Vec<_> = indices.iter().map(|&t| ids[t]).collect();
        reverse.extend(samples(11, wanted, || {
            picks.iter().map(|&e| w.related_to::<Likes>(e).len()).sum()
        }));
        let gone: Vec<_> = (0..1000).map(|_| rng.index(N)).collect();
        let mut dead = vec![false; N];
        for &i in &gone {
            dead[i] = true;
        }
        let want: usize = edges
            .iter()
            .enumerate()
            .filter(|(i, _)| !dead[*i])
            .map(|(_, ts)| ts.iter().filter(|&&t| !dead[t]).count())
            .sum();
        let begin = Instant::now();
        for &i in &gone {
            w.despawn(ids[i]);
        }
        let after = tally(&mut w, &mut q);
        clean.push(ms(begin));
        assert_eq!(after, want);
        for (i, &e) in ids.iter().enumerate() {
            if !dead[i] {
                for t in w.targets::<Likes>(e) {
                    assert!(w.contains(t));
                }
            }
        }
    }
    report("relate_300k", builds, 158.0, "ms")
        & report("forward_pairs", reads, 0.62, "ms")
        & report("reverse_10k", reverse, 0.55, "ms")
        & report("cleanup_1k_and_recount", clean, 2.8, "ms")
}

/// Propagate a typed additive transform.
fn propagate<const D: usize>(w: &mut World) -> usize {
    w.propagate::<ChildOf, Local<D>, Global<D>>(|p, l| {
        Global(std::array::from_fn(|i| l.0[i] + p.map_or(0., |p| p.0[i])))
    })
    .unwrap()
}

/// Ten children under each of 10k parents.
fn shallow() -> bool {
    let mut w = World::new();
    let roots: Vec<_> = (0..10_000)
        .map(|i| w.spawn((Local([i as f32, 0.]), Global([0.; 2]))).unwrap())
        .collect();
    let mut kids = Vec::with_capacity(N);
    for &p in &roots {
        for j in 0..10 {
            let e = w.spawn((Local([j as f32, 1.]), Global([0.; 2]))).unwrap();
            w.relate::<ChildOf>(e, p).unwrap();
            kids.push(e);
        }
    }
    assert_eq!(propagate::<2>(&mut w), 110_000);
    let times = samples(19, 110_000, || propagate::<2>(&mut w));
    for (i, &e) in kids.iter().enumerate() {
        assert_eq!(
            w.get::<Global<2>>(e).unwrap().0,
            [(i / 10 + i % 10) as f32, 1.]
        );
    }
    report("propagate_110k", times, 1.1, "ms")
}

/// A deeper forest with incremental, oracle-checked reparenting and 3D transforms.
fn deep() -> bool {
    let mut w = World::new();
    let mut rng = Picks(0x1234_5678_9abc_def1);
    let mut nodes = Vec::with_capacity(N);
    let mut parents = vec![None; N];
    for (i, parent) in parents.iter_mut().enumerate() {
        let e = w.spawn((Local([1., 2., 3.]), Global([0.; 3]))).unwrap();
        if i >= 100 {
            let p = rng.parent(i);
            w.relate::<ChildOf>(e, nodes[p]).unwrap();
            *parent = Some(p);
        }
        nodes.push(e);
    }
    let children = samples(13, N - 100, || {
        nodes
            .iter()
            .map(|&e| w.related_to::<ChildOf>(e).len())
            .sum()
    });
    assert_eq!(propagate::<3>(&mut w), N);
    let mut moves = Picks(99);
    let mut edits = Vec::new();
    let mut order = Vec::new();
    let mut transforms = Vec::new();
    for frame in 0..50 {
        let begin = Instant::now();
        for _ in 0..100 {
            let child = 100 + moves.index(N - 100);
            let p = moves.parent(child);
            parents[child] = Some(p);
            w.relate::<ChildOf>(nodes[child], nodes[p]).unwrap();
        }
        edits.push(ms(begin));
        let begin = Instant::now();
        let n: usize = w
            .cascade_levels::<ChildOf>()
            .unwrap()
            .iter()
            .map(|l| l.len())
            .sum();
        order.push(ms(begin));
        assert_eq!(n, N);
        let begin = Instant::now();
        assert_eq!(propagate::<3>(&mut w), N);
        transforms.push(ms(begin));
        if frame % 10 == 0 || frame == 49 {
            let mut depths = vec![1u32; N];
            for (i, p) in parents.iter().enumerate() {
                if let Some(p) = *p {
                    depths[i] = 1 + depths[p];
                }
                let d = depths[i] as f32;
                assert_eq!(w.get::<Global<3>>(nodes[i]).unwrap().0, [d, 2. * d, 3. * d]);
            }
        }
    }
    edits.sort_by(f64::total_cmp);
    println!("reparent_100_edits median={:.3} ms", edits[edits.len() / 2]);
    report("list_children_100k", children, 1.6, "ms")
        & report("incremental_order_100_reparents", order, 0.35, "ms")
        & report("propagate_100k", transforms, 2.6, "ms")
}

/// Sum every instance's effective health through the public row-query entry point.
fn health_sum(w: &mut World, query: &mut QueryState<(Entity, Inherit<Health>)>) -> f64 {
    let mut sum = 0.;
    query.each(w, |(_, h)| sum += f64::from(h.0)).unwrap();
    sum
}

/// Measure one fresh-process working set including both the world and caller's live handles.
fn prefab_sample() {
    let before = memory::memory_mib().expect("the working-set benchmark requires Windows");
    let mut w = World::new();
    let payload: (Health, Level, Local<2>, Loadout, Attributes) = (
        Field(30.),
        Field(2),
        Local([0.; 2]),
        Field([1, 2]),
        Field([1.; 8]),
    );
    let p = w.spawn_prefab(payload).unwrap();
    let begin = Instant::now();
    let ids: Vec<_> = (0..N).map(|_| w.instantiate(p).unwrap()).collect();
    let build = ms(begin);
    let memory = memory::memory_mib().unwrap() - before;
    let mut query = QueryState::<(Entity, Inherit<Health>)>::new(&mut w).unwrap();
    let mut reads = samples(19, 3_000_000., || health_sum(&mut w, &mut query));
    reads.sort_by(f64::total_cmp);
    for &e in ids.iter().step_by(10) {
        w.get_mut_override::<Health>(e).unwrap().0 = 1.;
    }
    assert_eq!(health_sum(&mut w, &mut query), 2_710_000.);
    assert_eq!(
        w.get_inherited::<Attributes>(ids[N - 1]).unwrap().0,
        [1.; 8]
    );
    println!("{build} {memory} {}", reads[reads.len() / 2]);
}

/// Aggregate independent samples in the parent so allocator high-water marks do not cross runs.
fn prefabs() -> bool {
    let mut builds = Vec::new();
    let mut memory = Vec::new();
    let mut reads = Vec::new();
    for _ in 0..5 {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--prefab-sample")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let numbers: Vec<f64> = std::str::from_utf8(&output.stdout)
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let [build, mem, time] = numbers[..] else {
            panic!("invalid sample")
        };
        builds.push(build);
        memory.push(mem);
        reads.push(time);
    }
    report("instantiate_100k", builds, 27., "ms")
        & report("instances_100k_working_set", memory, 5.3, "MiB")
        & report("inherited_100k", reads, 0.19, "ms")
}

/// Run the graph workloads (those named after `--only`, or all), or print one prefab sample.
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().collect();
    if args.iter().any(|s| s == "--prefab-sample") {
        prefab_sample();
        return ExitCode::SUCCESS;
    }
    let mut ok = true;
    for (name, work) in [
        ("graph", graph as fn() -> bool),
        ("shallow", shallow),
        ("deep", deep),
        ("prefabs", prefabs),
    ] {
        if !args.iter().any(|s| s == "--only") || args.iter().any(|s| s == name) {
            ok &= work();
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
