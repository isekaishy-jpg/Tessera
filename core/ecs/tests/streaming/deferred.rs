use super::*;

#[test]
fn imports_publish_each_resident_reciprocal_component_once() {
    use std::sync::Mutex;
    struct Friends;
    impl Relation for Friends {
        const SYMMETRIC: bool = true;
    }
    for populated in [false, true] {
        let mut author = World::new();
        author.persist_relation::<Friends>().unwrap();
        let resident = author.spawn_empty();
        let existing = author.spawn_empty();
        if populated {
            author.relate::<Friends>(resident, existing).unwrap();
        }
        let initial = author.save_scene(&[resident, existing]).unwrap();
        let arrivals = [author.spawn_empty(), author.spawn_empty()];
        for (row, name) in arrivals.into_iter().zip(["first", "second"]) {
            author.set_name(row, name).unwrap();
            author.relate::<Friends>(row, resident).unwrap();
        }
        let file = author.save_scene(&arrivals).unwrap();
        for merge in [false, true] {
            let mut dest = World::new();
            dest.persist_relation::<Friends>().unwrap();
            let ids = dest.load(&initial).unwrap();
            let resident = ids[0];
            let events = Arc::new(Mutex::new(Vec::new()));
            for kind in [On::Add, On::Set] {
                let events = events.clone();
                dest.observe::<Targets<Friends>>(kind, move |w, e| {
                    assert_eq!(
                        w.targets::<Friends>(resident).count(),
                        2 + usize::from(populated)
                    );
                    assert!(
                        w.targets::<Friends>(resident)
                            .any(|other| w.name(other) == Some("second"))
                    );
                    events.lock().unwrap().push((e, kind));
                });
            }
            let old = Arc::new(Mutex::new(Vec::new()));
            let log = old.clone();
            dest.on_remove::<Targets<Friends>>(move |e, value| {
                log.lock().unwrap().push((e, value.to_vec()));
            });
            let rows = if merge {
                let mut worker = World::new();
                worker.persist_relation::<Friends>().unwrap();
                worker
                    .load_with(
                        &file,
                        LoadOptions {
                            keep_external: true,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                dest.merge(worker).unwrap()
            } else {
                dest.load(&file).unwrap()
            };
            let changed = if populated { On::Set } else { On::Add };
            assert_eq!(
                *events.lock().unwrap(),
                [(rows[0], On::Add), (rows[1], On::Add), (resident, changed)]
            );
            let expected = if populated {
                vec![(resident, vec![ids[1]])]
            } else {
                vec![]
            };
            assert_eq!(*old.lock().unwrap(), expected);
        }
    }
}

#[test]
fn independently_loaded_reciprocal_edges_publish_once() {
    struct Friends;
    impl Relation for Friends {
        const SYMMETRIC: bool = true;
    }
    struct Partners;
    impl Relation for Partners {
        const SYMMETRIC: bool = true;
        const EXCLUSIVE: bool = true;
    }
    fn check<R: Relation>() {
        let mut author = World::new();
        author.persist_relation::<R>().unwrap();
        let a = author.spawn_empty();
        let b = author.spawn_empty();
        author.relate::<R>(a, b).unwrap();
        let files = [a, b].map(|e| author.save_scene(&[e]).unwrap());
        for independent in [false, true] {
            let mut hub = World::new();
            hub.persist_relation::<R>().unwrap();
            for file in &files {
                let options = LoadOptions {
                    keep_external: true,
                    ..Default::default()
                };
                if independent {
                    let mut side = World::new();
                    side.persist_relation::<R>().unwrap();
                    let rows = side.load_with(file, options).unwrap();
                    side.move_to(&mut hub, &rows).unwrap();
                } else {
                    hub.load_with(file, options).unwrap();
                }
            }
            let mut dest = World::new();
            dest.merge(hub).unwrap();
            let [a, b] = [a, b].map(|e| dest.resolve(author.uid(e).unwrap()).unwrap());
            for (row, partner) in [(a, b), (b, a)] {
                assert_eq!(dest.targets::<R>(row).collect::<Vec<_>>(), [partner]);
                assert_eq!(
                    dest.related_to::<R>(row).iter().collect::<Vec<_>>(),
                    [partner]
                );
            }
        }
    }
    check::<Friends>();
    check::<Partners>();
}

#[test]
fn unresolved_siblings_share_one_scope_after_independent_transfers() {
    let mut author = World::new();
    let parent = author.spawn_empty();
    let mut hub = World::new();
    for segment in ["first", "second"] {
        let child = author.spawn_empty();
        author.relate::<ChildOf>(child, parent).unwrap();
        author.set_name(child, segment).unwrap();
        let (mut side, child) = worker(&author.save_scene(&[child]).unwrap());
        let moved = side.move_to(&mut hub, &[child]).unwrap()[0];
        if segment == "second" {
            assert!(hub.set_name(moved, "first").is_err());
            assert_eq!(hub.name(moved), Some("second"));
        }
    }
}

#[test]
fn resident_and_deferred_parent_scopes_agree_at_transfer_and_export() {
    let mut author = World::new();
    let parent = author.spawn_empty();
    let old = author.spawn_empty();
    author.relate::<ChildOf>(old, parent).unwrap();
    author.set_name(old, "part").unwrap();
    let child_file = author.save_scene(&[old]).unwrap();
    author.set_name(old, "old").unwrap();
    let sibling = author.spawn_empty();
    author.relate::<ChildOf>(sibling, parent).unwrap();
    author.set_name(sibling, "part").unwrap();
    let resident_file = author.save_scene(&[parent, sibling]).unwrap();

    let (mut side, child) = worker(&child_file);
    let mut dest = World::new();
    dest.load(&resident_file).unwrap();
    assert!(matches!(
        side.move_to(&mut dest, &[child]),
        Err(StorageError::DuplicateName(_))
    ));
    assert!(side.contains(child));
    assert_eq!(dest.len(), 2);
    side.load(&resident_file).unwrap();
    assert!(side.save().unwrap_err().0.contains("duplicate scoped name"));
    side.set_name(child, "another").unwrap();
    let mut replay = World::new();
    replay.load(&side.save().unwrap()).unwrap();
    let restored_parent = replay.resolve(author.uid(parent).unwrap()).unwrap();
    assert_eq!(replay.related_to::<ChildOf>(restored_parent).len(), 2);
}

#[test]
fn partial_move_preserves_a_symmetric_edge_when_the_later_loaded_target_sorts_first() {
    struct Ally;
    impl Relation for Ally {
        const SYMMETRIC: bool = true;
    }
    let mut author = World::new();
    author.persist_relation::<Ally>().unwrap();
    let target = author.spawn_empty();
    let source = author.spawn_empty();
    author.relate::<Ally>(source, target).unwrap();
    let selection = author.save_scene(&[source]).unwrap();
    author.unrelate::<Ally>(source, target).unwrap();
    let target_file = author.save_scene(&[target]).unwrap();
    let mut worker = World::new();
    worker.persist_relation::<Ally>().unwrap();
    let source_rows = worker
        .load_with(
            &selection,
            LoadOptions {
                keep_external: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut side = World::new();
    let moved = worker.move_to(&mut side, &source_rows).unwrap()[0];
    let arrived = side.load(&target_file).unwrap()[0];
    let file = side.save_scene(&[moved, arrived]).unwrap();
    let mut dest = World::new();
    dest.persist_relation::<Ally>().unwrap();
    let rows = dest.load(&file).unwrap();
    assert_eq!(dest.targets::<Ally>(rows[0]).collect::<Vec<_>>(), [rows[1]]);
    assert_eq!(dest.targets::<Ally>(rows[1]).collect::<Vec<_>>(), [rows[0]]);
}

#[test]
fn repeated_material_keys_are_cloned_only_once_during_a_whole_merge() {
    static COPIES: AtomicUsize = AtomicUsize::new(0);
    #[derive(Reflect, Eq, PartialEq, Hash)]
    struct Counted(u32);
    impl Clone for Counted {
        fn clone(&self) -> Self {
            COPIES.fetch_add(1, Ordering::Relaxed);
            Self(self.0)
        }
    }
    let mut src = World::new();
    src.persist_shared::<Counted>().unwrap();
    let a = src.spawn_empty();
    let b = src.spawn((Visible,)).unwrap();
    src.set_shared(a, Shared(Counted(8))).unwrap();
    src.set_shared(b, Shared(Counted(8))).unwrap();
    src.set_shared(b, Shared(Material(2))).unwrap();
    let start = COPIES.load(Ordering::Relaxed);
    let mut dest = World::new();
    let rows = dest.merge(src).unwrap();
    assert_eq!(COPIES.load(Ordering::Relaxed) - start, 1);
    assert!(
        rows.iter()
            .all(|&e| dest.shared::<Counted>(e).unwrap().0.0 == 8)
    );
}

fn worker(bytes: &[u8]) -> (World, Entity) {
    let mut world = World::new();
    world.persist::<Focus>().unwrap();
    let rows = world
        .load_with(
            bytes,
            LoadOptions {
                keep_external: true,
                ..Default::default()
            },
        )
        .unwrap();
    (world, rows[0])
}

#[test]
fn late_worker_arrivals_and_editor_reparent_survive_save_clone_and_partial_move() {
    let mut author = World::new();
    author.persist::<Focus>().unwrap();
    let p = author.spawn_empty();
    let c = author.spawn((Focus(p),)).unwrap();
    author.set_name(p, "parent").unwrap();
    author.relate::<ChildOf>(c, p).unwrap();
    author.set_name(c, "child").unwrap();
    let cid = author.uid(c).unwrap();
    let pid = author.uid(p).unwrap();
    let child = author.save_scene(&[c]).unwrap();
    let parent = author.save_scene(&[p]).unwrap();
    let (mut side, old_child) = worker(&child);
    assert!(side.clear_name(old_child));
    let root = side.spawn_empty();
    side.set_name(root, "renamed").unwrap();
    side.set_name(old_child, "renamed").unwrap();
    assert_eq!(side.lookup_path("renamed"), Some(root));
    let mut intermediate = World::new();
    side.move_to(&mut intermediate, &[old_child]).unwrap();
    let mut side = intermediate.clone_world().unwrap();
    side.load(&parent).unwrap();
    let entities = [side.resolve(cid).unwrap(), side.resolve(pid).unwrap()];
    let complete = side.save_scene(&entities).unwrap();
    let mut replay = World::new();
    replay.persist::<Focus>().unwrap();
    replay.load(&complete).unwrap();
    assert_eq!(
        replay.get::<Focus>(replay.resolve(cid).unwrap()).unwrap().0,
        replay.resolve(pid).unwrap()
    );
    let mut main = World::new();
    main.merge(side).unwrap();
    let final_child = main.resolve(cid).unwrap();
    let final_parent = main.resolve(pid).unwrap();
    assert_eq!(main.lookup_path("parent/renamed"), Some(final_child));
    assert_eq!(main.target::<ChildOf>(final_child), Some(final_parent));
    assert_eq!(main.get::<Focus>(final_child).unwrap().0, final_parent);
    let (mut side, c) = worker(&child);
    let other = side.spawn_empty();
    side.set_name(other, "replacement").unwrap();
    side.relate::<ChildOf>(c, other).unwrap();
    let mut main = World::new();
    main.load(&parent).unwrap();
    main.merge(side).unwrap();
    let final_child = main.resolve(cid).unwrap();
    assert_eq!(
        main.target::<ChildOf>(final_child),
        main.lookup_path("replacement")
    );
    assert_eq!(main.lookup_path("replacement/child"), Some(final_child));
    assert_eq!(
        main.get::<Focus>(final_child).unwrap().0,
        main.resolve(pid).unwrap()
    );
}

#[test]
fn independently_valid_scenes_cannot_join_into_a_hierarchy_cycle() {
    let mut author = World::new();
    let a = author.spawn_empty();
    let b = author.spawn_empty();
    author.relate::<ChildOf>(a, b).unwrap();
    let first = author.save_scene(&[a]).unwrap();
    author.unrelate::<ChildOf>(a, b).unwrap();
    author.relate::<ChildOf>(b, a).unwrap();
    let second = author.save_scene(&[b]).unwrap();
    let (mut side, _) = worker(&first);
    side.load(&second).unwrap();
    assert!(side.save().unwrap_err().0.contains("cyclic"));
    let mut main = World::new();
    let resident = main.spawn_empty();
    let stats = main.counters();
    assert!(main.merge(side).unwrap_err().0.contains("cyclic"));
    assert_eq!(main.counters(), stats);
    assert!(main.contains(resident));
}

#[test]
fn two_deferred_exclusive_partners_reject_before_either_reaches_the_resident() {
    struct Partner;
    impl Relation for Partner {
        const EXCLUSIVE: bool = true;
        const SYMMETRIC: bool = true;
    }
    let mut author = World::new();
    author.persist_relation::<Partner>().unwrap();
    let resident = author.spawn_empty();
    let resident_file = author.save_scene(&[resident]).unwrap();
    let mut files = Vec::new();
    for _ in 0..2 {
        let e = author.spawn_empty();
        author.relate::<Partner>(e, resident).unwrap();
        files.push(author.save_scene(&[e]).unwrap());
    }
    let mut side = World::new();
    side.persist_relation::<Partner>().unwrap();
    for file in files {
        side.load_with(
            &file,
            LoadOptions {
                keep_external: true,
                ..Default::default()
            },
        )
        .unwrap();
    }
    let mut dest = World::new();
    let r = dest.load(&resident_file).unwrap()[0];
    let counts = dest.counters();
    let mut resolved = side.clone_world().unwrap();
    resolved.load(&resident_file).unwrap();
    assert!(resolved.save().unwrap_err().0.contains("exclusive"));
    assert!(dest.merge(side).is_err());
    assert_eq!(dest.counters(), counts);
    assert_eq!(dest.target::<Partner>(r), None);
}

#[test]
fn an_outlying_live_slot_and_a_sparse_reference_merge_after_bulk_churn() {
    let mut side = World::new();
    side.persist::<Focus>().unwrap();
    let rows: Vec<_> = (0..72).map(|_| side.spawn_empty()).collect();
    for &e in &rows[..70] {
        side.despawn(e);
    }
    side.insert(rows[70], Focus(rows[71])).unwrap();
    let a = side.uid(rows[70]).unwrap();
    let b = side.uid(rows[71]).unwrap();
    let mut dest = World::new();
    dest.merge(side).unwrap();
    assert_eq!(
        dest.get::<Focus>(dest.resolve(a).unwrap()).unwrap().0,
        dest.resolve(b).unwrap()
    );
}
