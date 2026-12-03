//! Entity scene and simulation acceptance workloads from sprint 11.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Instant;
use tessera_asset::{Assets, Handle};
use tessera_bench::{ms, report};
use tessera_ecs::*;

#[path = "streaming/lod.rs"]
mod lod;

/// Spatial component used by procedural residents and by scene entities.
#[derive(Clone, Component, Reflect)]
struct Position([f32; 3]);

/// An NPC has an owning heap vector as well as a direct handle.
#[derive(Clone, Component, Reflect)]
struct Npc {
    /// Remaining hit points.
    hp: f32,
    /// Local guard post shared by this group.
    post: Entity,
    /// Owned waypoints pointing to the post and previous entity.
    route: Vec<Entity>,
}

/// A second table key that must coexist with the streamed section.
#[derive(Clone, Reflect, Eq, PartialEq, Hash)]
struct Material(u32);

/// Native mesh type owned by the asset registry.
struct Mesh;

/// Prepare the same file bindings in the authoring, worker and destination worlds.
fn enroll(w: &mut World, assets: &Assets<Mesh>) {
    w.persist::<Position>().unwrap();
    w.persist::<Npc>().unwrap();
    w.persist_shared::<Material>().unwrap();
    w.persist::<Handle<Mesh>>().unwrap();
    w.insert_clone_resource(assets.clone());
}

/// Build a scene with a root per fifty rows and a mesh on every other entity.
fn scene(n: usize, assets: &Assets<Mesh>) -> (Vec<u8>, Vec<Uid>) {
    let mut w = World::new();
    enroll(&mut w, assets);
    let mut rows = Vec::with_capacity(n);
    for i in 0..n {
        let p = Position([i as f32, 0., 1.]);
        let e = if i % 50 == 0 {
            w.spawn((p,)).unwrap()
        } else {
            let root = rows[i - i % 50];
            let e = w
                .spawn((
                    p,
                    Npc {
                        hp: 10.,
                        post: root,
                        route: vec![root, rows[i - 1]],
                    },
                ))
                .unwrap();
            w.relate::<ChildOf>(e, root).unwrap();
            e
        };
        if i % 2 == 0 {
            w.insert(e, assets.get(&format!("m{}.mesh", i % 20)))
                .unwrap();
        }
        if i % 3 == 0 {
            w.set_shared(e, Shared(Material((i % 8) as u32))).unwrap();
        }
        rows.push(e);
    }
    (
        w.save_scene(&rows).unwrap(),
        rows.iter().map(|&e| w.uid(e).unwrap()).collect(),
    )
}

/// Validate every owned value and UID after the complete publication call.
fn verify(w: &World, uids: &[Uid]) {
    let rows: Vec<_> = uids.iter().map(|&id| w.resolve(id).unwrap()).collect();
    for (i, &e) in rows.iter().enumerate() {
        assert_eq!(w.get::<Position>(e).unwrap().0, [i as f32, 0., 1.]);
        assert_eq!(w.shared::<Partition>(e).unwrap().0, Partition(100));
        assert_eq!(
            w.shared::<Material>(e).map(|v| v.0.0),
            (i % 3 == 0).then_some((i % 8) as u32)
        );
        if i % 2 == 0 {
            assert_eq!(
                w.get::<Handle<Mesh>>(e).unwrap().path(),
                format!("m{}.mesh", i % 20)
            );
        }
        if i % 50 != 0 {
            let root = rows[i - i % 50];
            let npc = w.get::<Npc>(e).unwrap();
            assert_eq!((npc.hp, npc.post), (10., root));
            assert_eq!(npc.route, [root, rows[i - 1]]);
            assert_eq!(w.target::<ChildOf>(e), Some(root));
        }
    }
}

/// Worker setup and decode, whole main-thread merge, grouped removal and ten fresh copies.
fn streaming() -> bool {
    let assets = Assets::default();
    let (bytes, uids) = scene(50_000, &assets);
    let (small, _) = scene(1000, &assets);
    let mut worker = Vec::new();
    let mut merge = Vec::new();
    let mut unload = Vec::new();
    let mut instance = Vec::new();
    let mut cascades = Vec::new();
    for _ in 0..9 {
        let mut w = World::new();
        enroll(&mut w, &assets);
        let resident = w
            .spawn_batch((0..200_000).map(|i| (Position([i as f32, 0., 0.]),)))
            .unwrap();
        for (i, &e) in resident.iter().enumerate() {
            w.set_shared(e, Shared(Partition((i % 16) as u64))).unwrap();
        }
        // The reference workload loads and retires the scene once before timing the worker merge.
        let direct = w.load(&bytes).unwrap();
        for e in direct {
            w.despawn(e);
        }
        let (side, elapsed) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let start = Instant::now();
                    let mut side = World::new();
                    enroll(&mut side, &assets);
                    side.load_with(
                        &bytes,
                        LoadOptions {
                            keep_external: true,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                    (side, ms(start))
                })
                .join()
                .unwrap()
        });
        worker.push(elapsed);
        let start = Instant::now();
        let rows = w.merge_section(side, Partition(100)).unwrap();
        merge.push(ms(start));
        assert_eq!(rows.len(), 50_000);
        verify(&w, &uids);
        let start = Instant::now();
        let count: usize = w
            .cascade_levels::<ChildOf>()
            .unwrap()
            .iter()
            .map(|level| level.len())
            .sum();
        cascades.push(ms(start));
        assert_eq!(count, 250_000);
        let start = Instant::now();
        let removed = w.despawn_shared(&Shared(Partition(100)));
        unload.push(ms(start));
        assert_eq!(removed, 50_000);
        assert_eq!(w.len(), 200_000);
        assert!(uids.iter().all(|&id| w.resolve(id).is_none()));
        for (i, &e) in resident.iter().enumerate() {
            assert_eq!(
                w.shared::<Partition>(e).unwrap().0,
                Partition((i % 16) as u64)
            );
            assert_eq!(w.get::<Position>(e).unwrap().0, [i as f32, 0., 0.]);
        }
        let start = Instant::now();
        let mut copies = Vec::new();
        for _ in 0..10 {
            copies.push(
                w.load_with(
                    &small,
                    LoadOptions {
                        fresh_uids: true,
                        ..Default::default()
                    },
                )
                .unwrap(),
            );
        }
        instance.push(ms(start) / 10.);
        for copy in copies {
            assert_eq!(copy.len(), 1000);
            assert_eq!(w.get::<Npc>(copy[999]).unwrap().post, copy[950]);
        }
    }
    cascades.sort_by(f64::total_cmp);
    println!(
        "cascade including all 200k resident roots: {:.3} ms",
        cascades[cascades.len() / 2]
    );
    report("worker_load_50k", worker, 56., "ms")
        & report("merge_50k", merge, 9.2, "ms")
        & report("unload_50k", unload, 8.6, "ms")
        & report("fresh_instance_1k", instance, 1., "ms")
}

/// Run the scene or LOD workload named on the command line, or both.
fn main() -> ExitCode {
    let mode = std::env::args().find(|s| s == "scene" || s == "lod");
    let ok = match mode.as_deref() {
        Some("scene") => streaming(),
        Some("lod") => lod::measure(),
        _ => streaming() & lod::measure(),
    };
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
