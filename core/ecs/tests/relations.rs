//! Graph consistency across query, scheduler, hierarchy and lifecycle entry points.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tessera_ecs::{
    ChildOf, Cleanup, Component, DynamicBundle, Entity, IncludeDisabled, Inherit, InstanceOf, On,
    Partition, Query, QueryState, Relation, ResMut, Schedule, Shared, Storage, StorageError,
    Target, Targets, Up, With, Without, World,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Local(i32);
impl Component for Local {}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Global(i32);
impl Component for Global {}
#[derive(Clone, Debug, PartialEq)]
struct Label(String);
impl Component for Label {}
#[derive(Clone, Debug, PartialEq)]
struct Color(u32);
impl Component for Color {
    const STORAGE: Storage = Storage::Sparse;
}
#[derive(Clone, Copy)]
struct Tag;
impl Component for Tag {}
enum Likes {}
impl Relation for Likes {}

#[test]
fn removing_a_group_filters_each_survivor_once_and_preserves_retired_self_edges() {
    let mut w = World::new();
    let [a, b, survivor, other] = std::array::from_fn(|_| w.spawn_empty());
    for e in [a, b] {
        w.set_shared(e, Shared(5u8)).unwrap();
    }
    for e in [a, b, other] {
        w.relate::<Likes>(survivor, e).unwrap();
    }
    w.relate::<Likes>(a, a).unwrap();
    w.relate::<Likes>(a, b).unwrap();
    let old = Arc::new(Mutex::new(HashMap::new()));
    let log = old.clone();
    w.on_remove::<Targets<Likes>>(move |e, value| {
        assert!(log.lock().unwrap().insert(e, value.to_vec()).is_none());
    });
    let sets = Arc::new(Mutex::new(Vec::new()));
    let log = sets.clone();
    w.observe::<Targets<Likes>>(On::Set, move |w, e| {
        assert_eq!(w.targets::<Likes>(e).collect::<Vec<_>>(), [other]);
        log.lock().unwrap().push(e);
    });
    assert_eq!(w.despawn_shared(&Shared(5u8)), 2);
    assert_eq!(*sets.lock().unwrap(), [survivor]);
    assert_eq!(
        *old.lock().unwrap(),
        HashMap::from([(a, vec![a, b]), (survivor, vec![a, b, other])])
    );
    assert_eq!(
        w.related_to::<Likes>(other).iter().collect::<Vec<_>>(),
        [survivor]
    );
}

#[test]
fn shared_retirement_never_delivers_an_unfinished_operations_notices() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut w = World::new();
    for _ in 0..2 {
        let e = w.spawn((Tag,)).unwrap();
        w.set_shared(e, Shared(7u8)).unwrap();
    }
    let calls = AtomicUsize::new(0);
    w.on_remove::<Tag>(move |_, _| {
        if calls.fetch_add(1, Ordering::Relaxed) == 1 {
            panic!("interrupted publication");
        }
    });
    let removed = Arc::new(Mutex::new(Vec::new()));
    let log = removed.clone();
    w.observe::<Tag>(On::Remove, move |_, e| log.lock().unwrap().push(e));
    assert!(catch_unwind(AssertUnwindSafe(|| w.despawn_shared(&Shared(7u8)))).is_err());
    let fresh = w.spawn((Tag,)).unwrap();
    assert!(w.despawn(fresh));
    assert_eq!(*removed.lock().unwrap(), [fresh]);
}

#[test]
fn retiring_routes_deliver_one_terminal_value_regardless_of_degree() {
    for degree in [8, 32, 128] {
        let mut world = World::new();
        let route = world.spawn_empty();
        let points: Vec<_> = (0..degree).map(|_| world.spawn_empty()).collect();
        for &point in &points {
            world.relate::<Likes>(route, point).unwrap();
        }
        let values = Arc::new(Mutex::new(Vec::new()));
        let old = values.clone();
        world.on_remove::<Targets<Likes>>(move |e, list| {
            old.lock().unwrap().push((e, list.to_vec()))
        });
        world.observe::<Targets<Likes>>(On::Set, |_, _| panic!("intermediate list published"));
        let removals = Arc::new(Mutex::new(Vec::new()));
        let log = removals.clone();
        world.observe::<Targets<Likes>>(On::Remove, move |w, e| {
            assert!(!w.contains(e));
            log.lock().unwrap().push(e);
        });
        assert!(world.despawn(route));
        assert!(
            points
                .iter()
                .all(|&p| world.related_to::<Likes>(p).is_empty())
        );
        assert_eq!(*values.lock().unwrap(), [(route, points)]);
        assert_eq!(*removals.lock().unwrap(), [route]);
    }
}
enum Paired {}
impl Relation for Paired {
    const EXCLUSIVE: bool = true;
    const SYMMETRIC: bool = true;
}
enum Friends {}
impl Relation for Friends {
    const SYMMETRIC: bool = true;
}
enum Owns {}
impl Relation for Owns {
    const CLEANUP: Cleanup = Cleanup::DespawnSource;
}
enum Route {}
impl Relation for Route {
    const EXCLUSIVE: bool = true;
}

#[test]
fn forward_and_reverse_edges_survive_replacement_duplicates_and_callbacks() {
    let mut w = World::new();
    let a = w.spawn_empty();
    let b = w.spawn_empty();
    let c = w.spawn_empty();
    let d = w.spawn_empty();
    assert!(w.relate::<Friends>(a, b).unwrap());
    assert!(!w.relate::<Friends>(b, a).unwrap());
    w.relate::<Friends>(b, c).unwrap();
    w.relate::<Friends>(c, c).unwrap();
    assert_eq!(w.related_to::<Friends>(c).len(), 2);
    assert!(w.unrelate::<Friends>(c, c).unwrap());
    assert_eq!(w.targets::<Friends>(c).collect::<Vec<_>>(), [b]);
    let observed = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&observed);
    w.observe::<Target<Paired>>(On::Set, move |w, source| {
        let target = w.target::<Paired>(source).unwrap();
        assert_eq!(w.target::<Paired>(target), Some(source));
        seen.lock().unwrap().push(source);
    });
    w.relate::<Paired>(a, b).unwrap();
    w.relate::<Paired>(c, d).unwrap();
    w.relate::<Paired>(a, c).unwrap();
    assert_eq!(w.target::<Paired>(a), Some(c));
    assert_eq!(w.target::<Paired>(c), Some(a));
    assert!(w.target::<Paired>(b).is_none());
    assert!(w.target::<Paired>(d).is_none());
    assert_eq!(observed.lock().unwrap().as_slice(), [a, c]);
    w.despawn(b);
    assert!(w.target::<Friends>(a).is_none());
    assert!(w.target::<Friends>(c).is_none());
    assert!(matches!(
        w.relate::<Likes>(a, b),
        Err(StorageError::MissingEntity(_))
    ));
    let recycled = w.spawn_empty();
    assert!(!w.related_to::<Friends>(recycled).iter().any(|_| true));
    let mut other = World::new();
    let foreign = other.spawn_empty();
    assert!(w.relate::<Likes>(a, foreign).is_err());
}

#[test]
fn managed_edges_are_readable_through_queries_and_reject_generic_writers() {
    let mut w = World::new();
    let a = w.spawn_empty();
    let b = w.spawn_empty();
    w.relate::<Likes>(a, b).unwrap();
    w.relate::<Route>(a, b).unwrap();
    let edge = *w.get::<Target<Route>>(a).unwrap();
    assert!(w.spawn((edge,)).is_err());
    assert!(w.insert(b, edge).is_err());
    assert!(w.remove::<Target<Route>>(a).is_none());
    assert!(w.get_mut::<Targets<Likes>>(a).is_none());
    assert!(QueryState::<&mut Target<Route>>::new(&mut w).is_err());
    assert!(w.dynamic_spawner().key::<Targets<Likes>>().is_err());
    let mut bundle = DynamicBundle::new(&w);
    assert!(bundle.push(&mut w, edge).is_err());
    let mut query = QueryState::<(Entity, &Targets<Likes>, &Target<Route>)>::new(&mut w).unwrap();
    let mut rows = Vec::new();
    query
        .each(&mut w, |(e, list, target)| {
            rows.push((e, list.to_vec(), target.uid()))
        })
        .unwrap();
    assert_eq!(rows, [(a, vec![b], w.uid(b).unwrap())]);
}

#[test]
fn destruction_and_partition_migrations_clean_edges_and_stop_ownership_cycles() {
    let mut w = World::new();
    let a = w.spawn_empty();
    let b = w.spawn_empty();
    let c = w.spawn_empty();
    let survivor = w.spawn_empty();
    w.relate::<Owns>(a, b).unwrap();
    w.relate::<Owns>(b, a).unwrap();
    w.relate::<ChildOf>(c, a).unwrap();
    w.relate::<Likes>(survivor, a).unwrap();
    for (e, cell) in [(a, 1), (b, 2), (c, 1), (survivor, 2)] {
        w.set_shared(e, Shared(Partition(cell))).unwrap();
    }
    let name = "kept";
    w.set_name(survivor, name).unwrap();
    assert_eq!(w.despawn_shared(&Shared(Partition(1))), 2);
    assert_eq!(w.len(), 1);
    assert!(w.get::<Targets<Likes>>(survivor).is_none());
    assert_eq!(w.lookup_path(name), Some(survivor));
    w.despawn_shared(&Shared(Partition(2)));
    assert!(w.lookup_path(name).is_none());
}

#[test]
fn path_and_subtree_changes_are_atomic_when_names_or_cycles_conflict() {
    let mut w = World::new();
    let root = w.spawn_empty();
    let room = w.spawn_empty();
    let door = w.spawn_empty();
    let spare = w.spawn_empty();
    w.set_name(root, "level").unwrap();
    w.relate::<ChildOf>(room, root).unwrap();
    w.set_name(room, "room").unwrap();
    w.relate::<ChildOf>(door, room).unwrap();
    w.set_name(door, "door").unwrap();
    w.set_name(spare, "door").unwrap();
    assert_eq!(w.path(door).as_deref(), Some("level/room/door"));
    assert!(w.unrelate::<ChildOf>(door, room).is_err());
    assert!(matches!(
        w.relate::<ChildOf>(root, door),
        Err(StorageError::RelationCycle)
    ));
    let other = w.spawn_empty();
    w.relate::<ChildOf>(other, root).unwrap();
    w.set_name(other, "door").unwrap();
    assert!(w.relate::<ChildOf>(door, root).is_err());
    assert_eq!(w.lookup_path("level/room/door"), Some(door));
    assert!(w.set_name(door, "bad/name").is_err());
    assert!(w.lookup_path("/level").is_none());
    w.set_name(other, "other").unwrap();
    w.relate::<ChildOf>(door, root).unwrap();
    assert_eq!(w.lookup_path("level/door"), Some(door));
    w.clear_name(root);
    assert!(w.path(door).is_none());
}

#[test]
fn incremental_levels_follow_physical_order_through_swaps_reparents_and_trim() {
    let mut w = World::new();
    let ids: Vec<_> = (0..48)
        .map(|i| w.spawn((Local(i), Global(0))).unwrap())
        .collect();
    for i in 4..ids.len() {
        w.relate::<ChildOf>(ids[i], ids[(i - 4) / 3]).unwrap();
    }
    let mut all = QueryState::<Entity, IncludeDisabled>::new(&mut w).unwrap();
    for step in 0..12 {
        let mut expected = Vec::<Vec<Entity>>::new();
        let mut ordered = Vec::new();
        all.each(&mut w, |e| ordered.push(e)).unwrap();
        for e in ordered {
            let mut d = 0;
            let mut next = w.target::<ChildOf>(e);
            while let Some(p) = next {
                d += 1;
                next = w.target::<ChildOf>(p);
            }
            if expected.len() <= d {
                expected.resize_with(d + 1, Vec::new);
            }
            expected[d].push(e);
        }
        let actual: Vec<Vec<_>> = w
            .cascade_levels::<ChildOf>()
            .unwrap()
            .iter()
            .map(|level| {
                let rows: Vec<_> = level.iter().collect();
                assert_eq!(level.len(), rows.len());
                rows
            })
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(
            w.propagate::<ChildOf, Local, Global>(|p, l| Global(l.0 + p.map_or(0, |p| p.0)))
                .unwrap(),
            w.len()
        );
        for level in expected {
            for e in level {
                let mut sum = 0;
                let mut node = Some(e);
                while let Some(n) = node {
                    sum += w.get::<Local>(n).unwrap().0;
                    node = w.target::<ChildOf>(n);
                }
                assert_eq!(w.get::<Global>(e), Some(&Global(sum)));
            }
        }
        let child = ids[24 + step];
        w.relate::<ChildOf>(child, ids[step % 4]).unwrap();
        w.insert(ids[step], Tag).unwrap();
        if step == 4 {
            w.trim_tables(0);
        }
    }
    let a = ids[0];
    let b = ids[1];
    w.relate::<Route>(a, b).unwrap();
    w.relate::<Route>(b, a).unwrap();
    assert!(matches!(
        w.cascade_levels::<Route>(),
        Err(StorageError::RelationCycle)
    ));
    w.unrelate::<Route>(a, b).unwrap();
    assert!(w.cascade_levels::<Route>().is_ok());
}

#[test]
fn prefab_roles_guard_live_instances_and_validate_inherited_children_before_spawning() {
    use tessera_ecs::Prefab;

    let mut world = World::new();
    let root = world.spawn_prefab((Tag,)).unwrap();
    let variant = world.spawn_prefab((Tag,)).unwrap();
    world.relate::<InstanceOf>(variant, root).unwrap();
    assert!(world.remove::<Prefab>(root).is_none());
    assert!(world.get::<Prefab>(root).is_some());

    let child = world.spawn_empty();
    world.relate::<ChildOf>(child, root).unwrap();
    let count = world.len();
    for definition in [root, variant] {
        let result = world.instantiate(definition);
        assert!(matches!(result, Err(StorageError::ExpectedPrefab(e)) if e == child));
        assert_eq!(world.len(), count);
    }
    assert_eq!(
        world
            .related_to::<InstanceOf>(root)
            .iter()
            .collect::<Vec<_>>(),
        [variant]
    );
    world.insert(child, Prefab).unwrap();
    let instance = world.instantiate(variant).unwrap();
    let instance_uid = world.uid(instance).unwrap();
    let child_uid = world.uid(child).unwrap();
    let mut restored = World::new();
    restored.load(&world.save().unwrap()).unwrap();
    let instance = restored.resolve(instance_uid).unwrap();
    let children: Vec<_> = restored.related_to::<ChildOf>(instance).iter().collect();
    assert_eq!(children.len(), 1);
    assert_eq!(
        restored.target::<InstanceOf>(children[0]),
        restored.resolve(child_uid)
    );
}

#[test]
fn prefabs_inherit_children_and_owned_overrides_across_clone_and_deletion() {
    let mut w = World::new();
    let base = w.spawn_prefab((Label("oak".into()), Color(7))).unwrap();
    let child = w.spawn_prefab((Local(3),)).unwrap();
    w.relate::<ChildOf>(child, base).unwrap();
    w.set_name(child, "branch").unwrap();
    let variant = w.spawn_prefab((Tag,)).unwrap();
    w.relate::<InstanceOf>(variant, base).unwrap();
    let a = w.instantiate(variant).unwrap();
    let b = w.instantiate(base).unwrap();
    w.set_name(a, "a").unwrap();
    w.set_name(b, "b").unwrap();
    assert_eq!(
        w.get_inherited::<Local>(w.lookup_path("a/branch").unwrap()),
        Some(&Local(3))
    );
    w.get_mut_override::<Label>(a).unwrap().0.push('!');
    w.insert(base, Label("ash".into())).unwrap();
    assert_eq!(w.get_inherited::<Label>(b).unwrap().0, "ash");
    let mut owners =
        QueryState::<(Entity, Inherit<Label>, tessera_ecs::Has<Label>)>::new(&mut w).unwrap();
    let mut ownership = HashMap::new();
    owners
        .each(&mut w, |(e, _, owned)| {
            ownership.insert(e, owned);
        })
        .unwrap();
    assert_eq!(ownership, HashMap::from([(a, true), (b, false)]));
    let mut q = QueryState::<(Entity, Inherit<Label>, Inherit<Color>)>::new(&mut w).unwrap();
    let mut values = HashMap::new();
    q.each(&mut w, |(e, l, c)| {
        values.insert(e, (l.0.clone(), c.0));
    })
    .unwrap();
    assert_eq!(
        values,
        HashMap::from([(a, ("oak!".into(), 7)), (b, ("ash".into(), 7))])
    );
    let cloned = w.clone_world().unwrap();
    let ca = cloned.resolve(w.uid(a).unwrap()).unwrap();
    let cv = cloned.resolve(w.uid(variant).unwrap()).unwrap();
    assert_eq!(cloned.target::<InstanceOf>(ca), Some(cv));
    assert_eq!(cloned.related_to::<InstanceOf>(cv).len(), 1);
    assert_eq!(
        cloned
            .path(cloned.lookup_path("a/branch").unwrap())
            .as_deref(),
        Some("a/branch")
    );
    w.despawn(base);
    assert!(w.contains(a) && w.contains(b) && w.contains(variant));
    assert!(w.get_inherited::<Label>(b).is_none());
    assert_eq!(w.get_inherited::<Label>(a).unwrap().0, "oak!");
    let bchild = w.lookup_path("b/branch").unwrap();
    w.despawn(b);
    assert!(!w.contains(bchild));
}

#[test]
fn moves_preserve_internal_edges_and_clean_both_sides_of_the_cut() {
    let mut w = World::new();
    let mut dest = World::new();
    let root = w.spawn_empty();
    let child = w.spawn_empty();
    let owned = w.spawn_empty();
    let stays = w.spawn_empty();
    w.set_name(root, "root").unwrap();
    w.relate::<ChildOf>(child, root).unwrap();
    w.set_name(child, "child").unwrap();
    w.relate::<ChildOf>(owned, root).unwrap();
    for (a, b) in [(root, child), (root, stays), (stays, child)] {
        w.relate::<Likes>(a, b).unwrap();
    }
    let collision = dest.spawn_empty();
    dest.set_name(collision, "root").unwrap();
    assert!(matches!(
        w.move_to(&mut dest, &[root, child]),
        Err(StorageError::DuplicateName(_))
    ));
    assert!(w.contains(owned));
    dest.clear_name(collision);
    assert!(matches!(
        w.move_to(&mut dest, &[root, root]),
        Err(StorageError::DuplicateEntity(e)) if e == root
    ));
    let moved = w.move_to(&mut dest, &[child, root]).unwrap();
    let (c, r) = (moved[0], moved[1]);
    assert!(!w.contains(owned));
    assert!(w.contains(stays));
    assert!(w.target::<Likes>(stays).is_none());
    assert_eq!(dest.targets::<Likes>(r).collect::<Vec<_>>(), [c]);
    assert_eq!(dest.related_to::<Likes>(c).iter().collect::<Vec<_>>(), [r]);
    assert_eq!(dest.lookup_path("root/child"), Some(c));
    assert_eq!(dest.target::<ChildOf>(c), Some(r));
    let p = dest.spawn_prefab((Color(2),)).unwrap();
    let i = dest.instantiate(p).unwrap();
    let received = dest.move_to(&mut w, &[p, i]).unwrap();
    assert_eq!(w.target::<InstanceOf>(received[1]), Some(received[0]));
    assert_eq!(w.related_to::<InstanceOf>(received[0]).len(), 1);
    let returned = w.move_to(&mut dest, &[received[1]]).unwrap()[0];
    assert!(dest.get_inherited::<Color>(returned).is_none());
    assert!(w.related_to::<InstanceOf>(received[0]).is_empty());
}

#[test]
fn ownership_cleanup_finishes_before_a_removal_hook_can_interrupt_it() {
    let mut w = World::new();
    let root = w.spawn((Tag,)).unwrap();
    let child = w.spawn_empty();
    let survivor = w.spawn_empty();
    w.set_name(root, "root").unwrap();
    w.relate::<ChildOf>(child, root).unwrap();
    w.set_name(child, "leaf").unwrap();
    w.relate::<Likes>(survivor, child).unwrap();
    w.on_remove::<Tag>(|_, _| panic!("interrupt retirement"));
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.despawn(root)));
    assert!(caught.is_err());
    assert_eq!(w.len(), 1);
    assert!(w.name(child).is_none());
    assert!(w.lookup_path("root/leaf").is_none());
    assert!(w.targets::<Likes>(survivor).next().is_none());
    w.set_name(survivor, "root").unwrap();
}

#[test]
fn panicking_application_remapper_leaves_both_worlds_unchanged() {
    #[derive(Clone)]
    struct Interrupted;
    impl Component for Interrupted {
        const REMAP: Option<tessera_ecs::EntityRemapper<Self>> = Some(|_, _| panic!("remap"));
    }
    let mut w = World::new();
    let mut dest = World::new();
    let a = w.spawn((Interrupted,)).unwrap();
    let b = w.spawn_empty();
    let child = w.spawn_empty();
    let survivor = w.spawn_empty();
    w.set_name(a, "root").unwrap();
    w.relate::<Likes>(a, b).unwrap();
    w.relate::<Likes>(a, survivor).unwrap();
    w.relate::<Likes>(survivor, b).unwrap();
    w.relate::<ChildOf>(child, a).unwrap();
    let counters = (w.counters(), dest.counters());
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.move_to(&mut dest, &[a, b]).unwrap();
        }))
        .is_err()
    );
    assert_eq!(w.len(), 4);
    assert!(dest.is_empty());
    assert_eq!((w.counters(), dest.counters()), counters);
    assert_eq!(w.lookup_path("root"), Some(a));
    assert_eq!(w.targets::<Likes>(a).collect::<Vec<_>>(), [b, survivor]);
    assert_eq!(w.targets::<Likes>(survivor).collect::<Vec<_>>(), [b]);
    let mut sources: Vec<_> = w.related_to::<Likes>(b).iter().collect();
    sources.sort_unstable_by_key(|&e| w.uid(e).unwrap());
    assert_eq!(sources, [a, survivor]);
    assert_eq!(w.target::<ChildOf>(child), Some(a));
    assert_eq!(
        w.related_to::<ChildOf>(a).iter().collect::<Vec<_>>(),
        [child]
    );

    w.remove::<Interrupted>(a).unwrap();
    let moved = w.move_to(&mut dest, &[a, b]).unwrap();
    assert_eq!(dest.lookup_path("root"), Some(moved[0]));
    assert_eq!(
        dest.targets::<Likes>(moved[0]).collect::<Vec<_>>(),
        [moved[1]]
    );
    assert!(!w.contains(child));
    assert_eq!(w.targets::<Likes>(survivor).count(), 0);
}

#[test]
fn point_traversal_preserves_caller_order_and_skips_cycles_without_a_value() {
    let mut w = World::new();
    let source = w.spawn_empty();
    let parent = w.spawn((Local(10),)).unwrap();
    let a = w.spawn_empty();
    let b = w.spawn_empty();
    for (from, to) in [(a, b), (b, a), (source, parent)] {
        w.relate::<Route>(from, to).unwrap();
    }
    let mut q = QueryState::<(Entity, Up<Route, Local>)>::new(&mut w).unwrap();
    let mut rows = Vec::new();
    q.each_in(&mut w, &[a, source, b, source], |(e, v)| {
        rows.push((e, v.0))
    })
    .unwrap();
    assert_eq!(rows, [(source, 10), (source, 10)]);
}

#[test]
fn interrupted_propagation_marks_exactly_the_installed_outputs() {
    let mut w = World::new();
    let rows: Vec<_> = (0..8)
        .map(|i| w.spawn((Local(i), Global(-1))).unwrap())
        .collect();
    let mut changed = QueryState::<Entity, tessera_ecs::Changed<Global>>::new(&mut w).unwrap();
    changed.each(&mut w, |_| ()).unwrap();
    w.advance_tick();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        w.propagate::<ChildOf, Local, Global>(|_, local| {
            assert_ne!(local.0, 3);
            Global(local.0)
        })
    }));
    assert!(caught.is_err());
    let mut actual = Vec::new();
    changed.each(&mut w, |e| actual.push(e)).unwrap();
    assert_eq!(actual, rows[..3]);
    for (i, &e) in rows.iter().enumerate() {
        assert_eq!(
            w.get::<Global>(e).unwrap().0,
            if i < 3 { i as i32 } else { -1 }
        );
    }
}

#[test]
fn fallible_toggle_snapshot_precedes_every_ownership_edit_in_both_worlds() {
    struct Fragile;
    impl Clone for Fragile {
        fn clone(&self) -> Self {
            panic!("interrupted value snapshot")
        }
    }
    impl Component for Fragile {
        const STORAGE: Storage = Storage::Toggle;
    }
    let mut w = World::new();
    let mut dest = World::new();
    let root = w.spawn_empty();
    let child = w.spawn((Fragile,)).unwrap();
    w.relate::<ChildOf>(child, root).unwrap();
    w.set_name(root, "root").unwrap();
    w.set_name(child, "child").unwrap();
    w.on_remove::<Fragile>(|_, _| {});
    for transfer in [false, true] {
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if transfer {
                    w.move_to(&mut dest, &[root]).unwrap();
                } else {
                    w.despawn(root);
                }
            }))
            .is_err()
        );
        assert!(dest.is_empty());
        assert_eq!(w.lookup_path("root/child"), Some(child));
        assert_eq!(w.target::<ChildOf>(child), Some(root));
        assert_eq!(w.related_to::<ChildOf>(root).len(), 1);
    }
}

#[test]
fn mixed_prefab_and_child_cycle_is_rejected_before_creating_any_instance() {
    let mut w = World::new();
    let root = w.spawn_prefab((Local(1),)).unwrap();
    let variant = w.spawn_prefab((Local(2),)).unwrap();
    w.relate::<InstanceOf>(variant, root).unwrap();
    w.relate::<ChildOf>(variant, root).unwrap();
    assert!(matches!(
        w.instantiate(root),
        Err(StorageError::RelationCycle)
    ));
    assert_eq!(w.len(), 2);
    assert_eq!(w.related_to::<InstanceOf>(root).len(), 1);
}

#[test]
fn indexed_fan_in_repairs_swapped_sources_and_preserves_value_hook_snapshots() {
    let mut w = World::new();
    let root = w.spawn_empty();
    let other = w.spawn_empty();
    let children: Vec<_> = (0..260).map(|_| w.spawn_empty()).collect();
    for &e in &children {
        w.relate::<Likes>(e, root).unwrap();
    }
    let history = Arc::new(Mutex::new(Vec::new()));
    let records = history.clone();
    w.on_remove::<Targets<Likes>>(move |e, old| {
        records.lock().unwrap().push((e, old.to_vec()));
    });
    w.relate::<Likes>(children[1], other).unwrap();
    w.unrelate::<Likes>(children[1], root).unwrap();
    assert_eq!(
        history.lock().unwrap().as_slice(),
        [(children[1], vec![root]), (children[1], vec![root, other]),]
    );
    for &e in children.iter().step_by(2) {
        w.despawn(e);
    }
    let mut remaining: Vec<_> = w.related_to::<Likes>(root).iter().collect();
    remaining.sort_unstable_by_key(|&e| w.uid(e).unwrap().get());
    assert_eq!(
        remaining,
        children[3..].iter().step_by(2).copied().collect::<Vec<_>>()
    );
}

#[test]
fn scheduled_traversal_grants_cover_remote_rows_and_mix_with_independent_writes() {
    type ParentInputs<'w> =
        Query<'w, (Up<ChildOf, Color>, Up<ChildOf, Local>, &'static mut Global)>;
    let mut w = World::new();
    let parent = w.spawn((Color(9), Local(2))).unwrap();
    let middle = w.spawn_empty();
    let leaf = w.spawn((Tag, Global(0))).unwrap();
    w.relate::<ChildOf>(middle, parent).unwrap();
    w.relate::<ChildOf>(leaf, middle).unwrap();
    assert!(QueryState::<(Up<ChildOf, Local>, &mut Local)>::new(&mut w).is_err());
    let reads = QueryState::<Up<ChildOf, Local>, With<Tag>>::new(&mut w).unwrap();
    let writes = QueryState::<&mut Local, Without<Tag>>::new(&mut w).unwrap();
    assert!(reads.access().conflicts(writes.access()));
    let mut s = Schedule::new();
    w.insert_resource(0usize);
    s.add(
        &mut w,
        "from parent",
        |mut q: ParentInputs<'_>, mut count: ResMut<'_, usize>| {
            q.each(|(c, l, mut g)| {
                g.0 = c.0 as i32 + l.0;
                *count += 1;
            });
        },
    )
    .unwrap();
    s.run(&mut w).unwrap();
    assert_eq!(w.get::<Global>(leaf), Some(&Global(11)));
    assert_eq!(w.resource::<usize>(), Some(&1));
    let p = w.spawn_prefab((Local(3),)).unwrap();
    let i = w.instantiate(p).unwrap();
    w.insert(i, Global(0)).unwrap();
    s.add(
        &mut w,
        "inherit",
        |mut q: Query<'_, (Inherit<Local>, &mut Global)>| {
            q.each(|(l, mut g)| g.0 = l.0);
        },
    )
    .unwrap();
    s.run(&mut w).unwrap();
    assert_eq!(w.get::<Global>(i), Some(&Global(3)));

    let parent_uid = w.uid(parent).unwrap();
    let leaf_uid = w.uid(leaf).unwrap();
    s.add(
        &mut w,
        "parent writer",
        move |mut q: Query<'_, &mut Local, Without<Tag>>| {
            assert!(q.get_uid(leaf_uid).is_none());
            q.get_uid(parent_uid).unwrap().0 += 10;
        },
    )
    .unwrap();
    s.before("parent writer", "from parent").unwrap();
    s.run(&mut w).unwrap();
    assert_eq!(w.get::<Global>(leaf), Some(&Global(21)));
    w.trim_tables(0);
    s.run(&mut w).unwrap();
    assert_eq!(w.get::<Global>(leaf), Some(&Global(31)));
}
