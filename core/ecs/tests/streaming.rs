//! Public streaming, ownership and simulation contracts across independent live worlds.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tessera_ecs::*;

#[path = "streaming/deferred.rs"]
mod deferred;

#[derive(Clone, Component, Reflect)]
struct Route {
    post: Entity,
    stops: Vec<Entity>,
    weights: HashMap<Entity, u32>,
}

#[derive(Clone, Component, Reflect)]
#[component(storage = "sparse", reflect)]
struct Focus(Entity);

#[derive(Clone, Component, Reflect)]
#[component(storage = "toggle", reflect)]
struct Visible;

#[derive(Clone, Eq, PartialEq, Hash, Debug, Reflect)]
struct Material(u32);

#[derive(Clone, Eq, PartialEq, Hash, Debug, Reflect)]
struct Owner(Entity);

struct Mesh(u32);

/// Persist every component and shared value of this suite and share `assets` with `w`.
fn enroll(w: &mut World, assets: &Assets<Mesh>) {
    w.persist::<Route>().unwrap();
    w.persist::<Focus>().unwrap();
    w.persist::<Visible>().unwrap();
    w.persist::<Handle<Mesh>>().unwrap();
    w.persist::<WeakHandle<Mesh>>().unwrap();
    w.persist_shared::<Material>().unwrap();
    w.persist_shared::<Owner>().unwrap();
    w.insert_clone_resource(assets.clone());
}

#[test]
fn worker_scopes_assets_and_external_fields_publish_as_one_scene() {
    let assets = Assets::default();
    let mut origin = World::new();
    enroll(&mut origin, &assets);
    let outside = origin.spawn_empty();
    let root = origin.spawn_empty();
    let child = origin.spawn_empty();
    origin.relate::<ChildOf>(root, outside).unwrap();
    origin.relate::<ChildOf>(child, root).unwrap();
    for (e, name) in [(outside, "town"), (root, "room"), (child, "chair")] {
        origin.set_name(e, name).unwrap();
    }
    origin
        .insert(
            child,
            Route {
                post: root,
                stops: vec![root, outside],
                weights: [(root, 1), (outside, 2)].into(),
            },
        )
        .unwrap();
    origin.insert(child, Focus(outside)).unwrap();
    origin.insert(child, Visible).unwrap();
    let handle = assets.get("studio/chair");
    handle.replace(Mesh(8));
    origin.insert(child, handle.clone()).unwrap();
    origin.insert(root, handle.downgrade()).unwrap();
    origin.set_shared(root, Shared(Material(3))).unwrap();
    origin.set_shared(child, Shared(Material(3))).unwrap();
    origin.set_shared(child, Shared(Owner(root))).unwrap();
    let bytes = origin.save_scene(&[child, root]).unwrap();
    assert_eq!(bytes, origin.save_scene(&[root, child]).unwrap());
    assert!(origin.save_scene(&[root, root]).is_err());
    let mut worker = World::new();
    enroll(&mut worker, &assets);
    assert!(worker.load(&bytes).is_err());
    let workers = worker.load_with(&bytes, keep_external()).unwrap();
    assert_eq!(worker.len(), 2);
    let placeholder = worker.get::<Focus>(workers[1]).unwrap().0;
    assert!(!worker.contains(placeholder));
    let mut main = World::new();
    enroll(&mut main, &assets);
    let target = main.load(&origin.save_scene(&[outside]).unwrap()).unwrap()[0];
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    main.observe::<Route>(On::Add, move |w, e| {
        let parent = w.target::<ChildOf>(e).unwrap();
        assert_eq!(w.target::<ChildOf>(parent), Some(target));
        assert_eq!(w.lookup_path("town/room/chair"), Some(e));
        seen.fetch_add(1, Ordering::Relaxed);
    });
    let mut merge = main.prepare_merge(worker, Some(Partition(4)));
    assert!(!merge.step(&main, 1).unwrap());
    assert_eq!(main.len(), 1);
    let kept = main.spawn_empty();
    while !merge.step(&main, 1).unwrap() {
        assert_eq!(main.len(), 2);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let received = merge.finish(&mut main).unwrap();
    let root = main.lookup_path("town/room").unwrap();
    let child = main.lookup_path("town/room/chair").unwrap();
    assert!(received.contains(&root) && received.contains(&child));
    let route = main.get::<Route>(child).unwrap();
    assert_eq!(route.post, root);
    assert_eq!(route.stops, [root, target]);
    assert_eq!(route.weights[&target], 2);
    assert_eq!(route.weights[&root], 1);
    assert_eq!(main.get::<Focus>(child).unwrap().0, target);
    assert!(main.get::<Visible>(child).is_some());
    assert_eq!(main.shared::<Material>(child).unwrap().0, Material(3));
    assert_eq!(main.shared::<Owner>(child).unwrap().0, Owner(root));
    assert_eq!(main.shared::<Partition>(child).unwrap().0, Partition(4));
    assert_eq!(
        main.get::<Handle<Mesh>>(child).unwrap().value().unwrap().0,
        8
    );
    assert_eq!(
        main.get::<WeakHandle<Mesh>>(root)
            .unwrap()
            .upgrade()
            .unwrap()
            .path(),
        handle.path()
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(main.despawn_shared(&Shared(Partition(4))), 2);
    assert!(main.contains(kept) && main.contains(target));
    assert_eq!(main.related_to::<ChildOf>(target).len(), 0);
}

#[test]
fn publication_rechecks_owners_scopes_and_external_lifetimes() {
    let mut source = World::new();
    source.persist::<Focus>().unwrap();
    let external = source.spawn_empty();
    let member = source.spawn((Focus(external),)).unwrap();
    let file = source.save_scene(&[member]).unwrap();
    let external_file = source.save_scene(&[external]).unwrap();
    let build = || {
        let mut side = World::new();
        side.persist::<Focus>().unwrap();
        side.load_with(&file, keep_external()).unwrap();
        side
    };
    let mut dest = World::new();
    dest.persist::<Focus>().unwrap();
    let old = dest.load(&external_file).unwrap()[0];
    let mut m = dest.prepare_merge(build(), None);
    assert!(m.step(&World::new(), 1).is_err());
    assert!(m.step(&dest, 2).unwrap());
    assert!(dest.despawn(old));
    let new = dest.load(&external_file).unwrap()[0];
    assert_ne!(new, old);
    assert!(m.finish(&mut dest).is_err());
    assert_eq!(dest.len(), 1);
    let mut duplicate = dest.prepare_merge(build(), None);
    assert!(duplicate.step(&dest, 10).unwrap());
    dest.load(&file).unwrap();
    assert!(duplicate.finish(&mut dest).is_err());
    assert_eq!(dest.len(), 2);
    let mut named = World::new();
    let e = named.spawn_empty();
    named.set_name(e, "root").unwrap();
    let mut prepared = dest.prepare_merge(named, None);
    assert!(prepared.step(&dest, 2).unwrap());
    dest.set_name(new, "root").unwrap();
    assert!(prepared.finish(&mut dest).is_err());
    assert_eq!(dest.lookup_path("root"), Some(new));
}

#[test]
fn fresh_instances_and_old_world_files_keep_their_reference_semantics() {
    let mut source = World::new();
    source.persist::<Route>().unwrap();
    let a = source.spawn_empty();
    let b = source
        .spawn((Route {
            post: a,
            stops: vec![a],
            weights: [(a, 3)].into(),
        },))
        .unwrap();
    source.relate::<ChildOf>(b, a).unwrap();
    let file = source.save_scene(&[a, b]).unwrap();
    let options = LoadOptions {
        fresh_uids: true,
        ..Default::default()
    };
    let mut dest = World::new();
    dest.persist::<Route>().unwrap();
    let first = dest.load_with(&file, options).unwrap();
    let second = dest.load_with(&file, options).unwrap();
    for group in [&first, &second] {
        assert_eq!(dest.target::<ChildOf>(group[1]), Some(group[0]));
        assert_eq!(dest.get::<Route>(group[1]).unwrap().weights[&group[0]], 3);
        assert_ne!(dest.uid(group[0]), source.uid(a));
    }
    assert_ne!(dest.uid(first[0]), dest.uid(second[0]));
    let mut old = b"TSECS\0\x01\0".to_vec();
    old.extend_from_slice(&1u32.to_le_bytes());
    old.extend_from_slice(&(u64::MAX - 42).to_le_bytes());
    old.extend_from_slice(&[0; 16]);
    let old = dest.load(&old).unwrap()[0];
    assert_eq!(dest.uid(old).unwrap().get(), u64::MAX - 42);
}

#[test]
fn canceled_large_table_and_merged_occupied_table_keep_independent_rows() {
    #[derive(Clone, Component)]
    struct Item(String);

    let build = || {
        let mut side = World::new();
        side.spawn_batch((0..40).map(|i| (Item(i.to_string()),)))
            .unwrap();
        side
    };
    let mut w = World::new();
    let original = w.spawn((Item("resident".into()),)).unwrap();
    let retained = w.reserve();
    let mut prep = w.prepare_merge(build(), None);
    for _ in 0..12 {
        assert!(!prep.step(&w, 5).unwrap());
        assert_eq!(w.len(), 1);
    }
    drop(prep);
    w.advance_tick();
    let ids = w.merge(build()).unwrap();
    for (i, &e) in ids.iter().enumerate() {
        assert_eq!(w.get::<Item>(e).unwrap().0, i.to_string());
        assert_eq!(w.changed_tick::<Item>(e), Some(w.tick()));
    }
    assert_eq!(w.get::<Item>(original).unwrap().0, "resident");
    w.materialize(retained).unwrap();
}

#[test]
fn weak_registry_and_hysteresis_have_explicit_lifetimes_and_boundaries() {
    struct Payload(Arc<AtomicUsize>);

    impl Drop for Payload {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let counter = Arc::new(AtomicUsize::new(0));
    let assets = Assets::default();
    let weak = assets.weak("m");
    let a = assets.get("m");
    a.replace(Payload(counter.clone()));
    let b = weak.upgrade().unwrap();
    drop(a);
    assert!(b.value().is_some());
    drop(b);
    assert_eq!(counter.load(Ordering::Relaxed), 1);
    assert!(weak.upgrade().is_none());
    let reloaded = assets.get("m");
    assert!(weak.upgrade().is_some());
    drop(reloaded);
    let policy = LodPolicy::new(&[1, 4, 16], &[(9., 11.), (29., 31.)]).unwrap();
    assert_eq!(policy.tier(0, 11.), Some(0));
    assert_eq!(policy.tier(1, 9.), Some(1));
    assert_eq!(policy.tier(2, 8.), Some(0));
    assert_eq!(policy.tier(0, 35.), Some(2));
    assert!(!policy.due(2, 4));
    assert!(policy.due(1, 4));
    assert!(policy.due(2, 16));
    assert_eq!(policy.tier(0, f32::NAN), None);
    assert!(LodPolicy::new(&[1, 0], &[(1., 2.)]).is_none());
}

/// Run a merge's preparation until it is ready or fails.
fn prepare(merge: &mut Merge, main: &World) -> Result<(), ReflectError> {
    while !merge.step(main, 1)? {}
    Ok(())
}

#[test]
fn translated_map_keys_that_collide_fail_the_merge_and_leave_main_unchanged() {
    #[derive(Clone, Component, Reflect)]
    #[component(reflect)]
    struct Weights(HashMap<Entity, u32>);

    let mut origin = World::new();
    origin.persist::<Focus>().unwrap();
    let outside = origin.spawn_empty();
    let member = origin.spawn((Focus(outside),)).unwrap();
    let mut main = World::new();
    main.persist::<Focus>().unwrap();
    let target = main.load(&origin.save_scene(&[outside]).unwrap()).unwrap()[0];
    let mut side = World::new();
    side.persist::<Focus>().unwrap();
    let file = origin.save_scene(&[member]).unwrap();
    let row = side.load_with(&file, keep_external()).unwrap()[0];
    let placeholder = side.get::<Focus>(row).unwrap().0;
    side.insert(row, Weights([(placeholder, 1), (target, 2)].into()))
        .unwrap();
    let before = (main.len(), main.counters());
    let mut merge = main.prepare_merge(side, None);
    assert_eq!(
        prepare(&mut merge, &main),
        Err(ReflectError("remapped map keys collide".into()))
    );
    assert!(merge.step(&main, 1).is_err());
    drop(merge);
    assert_eq!((main.len(), main.counters()), before);
    assert!(main.contains(target));
}

/// Rows in the unloaded zone, valued `0..ZONE`.
const ZONE: u32 = 8;

/// Dense value carried by every zone row.
#[derive(Clone, Component)]
struct Cargo(u32);

/// Spawn the zone keyed by `Partition(9)` and return its rows.
fn spawn_zone(w: &mut World) -> Vec<Entity> {
    let rows = w.spawn_batch((0..ZONE).map(|i| (Cargo(i),))).unwrap();
    for &e in &rows {
        w.set_shared(e, Shared(Partition(9))).unwrap();
    }
    rows
}

/// A scene holding one row whose `ChildOf` parent stays outside it, and the parent's scene.
fn external_scenes() -> (Vec<u8>, Vec<u8>) {
    let mut origin = World::new();
    let outside = origin.spawn_empty();
    let member = origin.spawn_empty();
    origin.relate::<ChildOf>(member, outside).unwrap();
    let member = origin.save_scene(&[member]).unwrap();
    (member, origin.save_scene(&[outside]).unwrap())
}

/// Load options that keep an unresolved parent as an external edge.
fn keep_external() -> LoadOptions {
    LoadOptions {
        keep_external: true,
        ..Default::default()
    }
}

#[test]
fn zone_unload_leaves_unrelated_features_intact() {
    #[derive(Clone, Component)]
    struct Post(u32);

    let (member, outside) = external_scenes();
    let mut w = World::new();
    w.persist::<Focus>().unwrap();
    w.persist::<Visible>().unwrap();
    let resident = w.load_with(&member, keep_external()).unwrap()[0];
    let zone = spawn_zone(&mut w);
    w.set_name(resident, "resident").unwrap();
    w.insert(resident, Focus(resident)).unwrap();
    w.insert(resident, Visible).unwrap();
    w.insert(resident, Post(1)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let hooked = calls.clone();
    w.on_remove::<Post>(move |_, _| {
        hooked.fetch_add(1, Ordering::Relaxed);
    });
    let observed = calls.clone();
    w.observe::<Post>(On::Remove, move |_, _| {
        observed.fetch_add(1, Ordering::Relaxed);
    });
    w.track_removed::<Post>();
    w.begin_undo().unwrap();
    w.get_mut::<Post>(resident).unwrap().0 = 2;
    assert_eq!(w.end_undo().unwrap(), 1);
    assert_eq!(w.despawn_shared(&Shared(Partition(9))), ZONE as usize);
    assert!(zone.iter().all(|&e| !w.contains(e)));
    assert_eq!(w.len(), 1);
    assert_eq!(w.name(resident), Some("resident"));
    assert_eq!(w.get::<Focus>(resident).unwrap().0, resident);
    assert!(w.get::<Visible>(resident).is_some());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(w.removed::<Post>().is_empty());
    assert!(w.undo().unwrap());
    assert_eq!(w.get::<Post>(resident).unwrap().0, 1);
    let mut main = World::new();
    main.persist::<Focus>().unwrap();
    main.persist::<Visible>().unwrap();
    let parent = main.load(&outside).unwrap()[0];
    let merged = main.merge(w).unwrap();
    assert_eq!(main.target::<ChildOf>(merged[0]), Some(parent));
}

#[test]
fn zone_unload_of_an_internal_hierarchy_clears_its_edges_and_cached_order() {
    let mut w = World::new();
    let resident = w.spawn_empty();
    let kid = w.spawn_empty();
    w.relate::<ChildOf>(kid, resident).unwrap();
    let zone = spawn_zone(&mut w);
    // Exclusive edges with both ends in the zone do not stop a bulk unload.
    for &child in &zone[1..] {
        w.relate::<ChildOf>(child, zone[0]).unwrap();
    }
    // An order cached before the unload must not survive it.
    assert_eq!(w.cascade_levels::<ChildOf>().unwrap().iter().count(), 2);
    assert_eq!(w.despawn_shared(&Shared(Partition(9))), ZONE as usize);
    assert!(zone.iter().all(|&e| !w.contains(e)));
    let fresh: Vec<_> = (0..ZONE).map(|_| w.spawn_empty()).collect();
    for &e in &fresh {
        assert!(w.related_to::<ChildOf>(e).is_empty());
        assert_eq!(w.target::<ChildOf>(e), None);
    }
    assert_eq!(
        w.related_to::<ChildOf>(resident).iter().collect::<Vec<_>>(),
        [kid]
    );
    let levels: Vec<Vec<Entity>> = w
        .cascade_levels::<ChildOf>()
        .unwrap()
        .iter()
        .map(|level| level.iter().collect())
        .collect();
    assert_eq!(levels.len(), 2);
    assert_eq!(levels[1], [kid]);
    assert_eq!(levels[0].len(), 1 + fresh.len());
    assert!(levels[0].contains(&resident));
    assert!(fresh.iter().all(|e| levels[0].contains(e)));
}

/// What sends a zone unload to per-row retirement: an obligation on zone rows or their
/// columns, or an edit open across the unload.
#[derive(Clone, Copy, Debug)]
enum Obligation {
    Hook,
    Log,
    Observer,
    Name,
    External,
    Sparse,
    Toggle,
    OpenEdit,
    Pin,
}

impl Obligation {
    const ALL: [Self; 9] = [
        Self::Hook,
        Self::Log,
        Self::Observer,
        Self::Name,
        Self::External,
        Self::Sparse,
        Self::Toggle,
        Self::OpenEdit,
        Self::Pin,
    ];
}

#[test]
fn zone_unload_keeps_each_obligation_result() {
    for obligation in Obligation::ALL {
        let (member, outside) = external_scenes();
        let mut w = World::new();
        w.persist::<Focus>().unwrap();
        w.persist::<Visible>().unwrap();
        let zone = spawn_zone(&mut w);
        let first = zone[0];
        let values = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut unloaded = ZONE as usize;
        match obligation {
            Obligation::Hook => {
                let log = values.clone();
                w.on_remove::<Cargo>(move |_, cargo| log.lock().unwrap().push(cargo.0));
            }
            Obligation::Log => w.track_removed::<Cargo>(),
            Obligation::Observer => {
                let log = events.clone();
                w.observe::<Cargo>(On::Remove, move |w, e| {
                    assert!(!w.contains(e));
                    log.lock().unwrap().push(e);
                });
            }
            Obligation::Name => w.set_name(first, "zone").unwrap(),
            Obligation::External => {
                let row = w.load_with(&member, keep_external()).unwrap()[0];
                w.set_shared(row, Shared(Partition(9))).unwrap();
                unloaded += 1;
            }
            Obligation::Sparse => {
                w.insert(first, Focus(first)).unwrap();
            }
            Obligation::Toggle => {
                w.insert(first, Visible).unwrap();
            }
            Obligation::OpenEdit => w.begin_undo().unwrap(),
            Obligation::Pin => {
                w.begin_undo().unwrap();
                w.get_mut::<Cargo>(first).unwrap().0 = 100;
                assert_eq!(w.end_undo().unwrap(), 1);
            }
        }
        assert_eq!(
            w.despawn_shared(&Shared(Partition(9))),
            unloaded,
            "{obligation:?}"
        );
        assert!(zone.iter().all(|&e| !w.contains(e)), "{obligation:?}");
        match obligation {
            Obligation::Hook => {
                let mut values = values.lock().unwrap().clone();
                values.sort_unstable();
                assert_eq!(values, (0..ZONE).collect::<Vec<_>>());
            }
            Obligation::Log | Obligation::Observer => {
                let mut removed = if matches!(obligation, Obligation::Log) {
                    w.removed::<Cargo>().to_vec()
                } else {
                    events.lock().unwrap().clone()
                };
                removed.sort_unstable_by_key(|e| zone.iter().position(|z| z == e));
                assert_eq!(removed, zone, "{obligation:?}");
            }
            Obligation::Name => {
                assert!(w.lookup_path("zone").is_none());
                let other = w.spawn_empty();
                w.set_name(other, "zone").unwrap();
            }
            Obligation::External => {
                let mut main = World::new();
                main.persist::<Focus>().unwrap();
                main.persist::<Visible>().unwrap();
                let parent = main.load(&outside).unwrap()[0];
                assert!(main.merge(w).unwrap().is_empty());
                assert!(main.related_to::<ChildOf>(parent).is_empty());
            }
            Obligation::Sparse | Obligation::Toggle => {
                for _ in 0..ZONE {
                    let fresh = w.spawn_empty();
                    assert!(w.get::<Focus>(fresh).is_none(), "{obligation:?}");
                    assert!(w.get::<Visible>(fresh).is_none(), "{obligation:?}");
                }
            }
            Obligation::OpenEdit => {
                assert_eq!(w.end_undo().unwrap(), ZONE as usize);
                assert!(w.undo().unwrap());
                for (i, &e) in zone.iter().enumerate() {
                    assert_eq!(w.get::<Cargo>(e).unwrap().0, i as u32);
                }
            }
            Obligation::Pin => {
                assert!(w.undo().unwrap());
                assert!(w.contains(first));
                assert_eq!(w.get::<Cargo>(first).unwrap().0, 0);
            }
        }
    }
}

#[test]
fn a_failed_translation_is_reported_before_the_remapper_error_it_causes() {
    #[derive(Clone)]
    struct Probe(Entity);

    impl Component for Probe {
        const REMAP: Option<EntityRemapper<Self>> = Some(|probe, map| {
            map(probe.0);
            Err(ReflectError("probe".into()))
        });
    }

    let mut stranger = World::new();
    let unknown = stranger.spawn_empty();
    let mut side = World::new();
    side.spawn((Probe(unknown),)).unwrap();
    let main = World::new();
    let mut merge = main.prepare_merge(side, None);
    assert_eq!(
        prepare(&mut merge, &main),
        Err(ReflectError("unknown external reference".into()))
    );
}
