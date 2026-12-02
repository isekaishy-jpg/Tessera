//! Rollback and editor history through the production world API.
use tessera_ecs::{Component, History, Partition, QueryState, Shared, World};

#[derive(Clone, Copy, Component, PartialEq, Debug)]
struct Position(i32);

#[derive(Clone, Copy, Component, PartialEq, Debug)]
struct Speed(i32);

#[test]
fn undo_hook_interruption_does_not_leak_notices_into_redo() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tessera_ecs::On;
    let mut w = World::new();
    let row = w.spawn((Position(1),)).unwrap();
    w.begin_undo().unwrap();
    w.insert(row, Position(2)).unwrap();
    w.end_undo().unwrap();
    let once = AtomicBool::new(true);
    w.on_remove::<Position>(move |_, _| {
        if once.swap(false, Ordering::Relaxed) {
            panic!("cancel first publication");
        }
    });
    w.insert_resource(Vec::<i32>::new());
    w.observe::<Position>(On::Set, |w, e| {
        let value = w.get::<Position>(e).unwrap().0;
        w.resource_mut::<Vec<i32>>().unwrap().push(value);
    });
    assert!(catch_unwind(AssertUnwindSafe(|| w.undo())).is_err());
    assert_eq!(w.get::<Position>(row), Some(&Position(1)));
    assert!(w.redo().unwrap());
    assert_eq!(w.resource::<Vec<i32>>().unwrap(), &[2]);
}

#[test]
fn frames_reuse_immutable_columns_and_distinguish_writes_in_the_same_tick() {
    assert!(History::new(0).is_err());
    let mut w = World::new();
    let row = w.spawn((Position(0), Speed(2))).unwrap();
    let mut h = History::new(3).unwrap();
    assert!(h.track::<Position>(&mut w).unwrap());
    assert!(!h.track::<Position>(&mut w).unwrap());
    h.track::<Speed>(&mut w).unwrap();
    h.record(&w, 1).unwrap();
    let original = h.bytes();
    h.record(&w, 2).unwrap();
    assert_eq!(h.bytes(), original);
    w.get_mut::<Position>(row).unwrap().0 = 7;
    h.record(&w, 3).unwrap();
    assert_eq!(h.bytes(), original + size_of::<Position>());
    let mut q = QueryState::<(&mut Position, &Speed)>::new(&mut w).unwrap();
    q.each_slices(&mut w, |(mut positions, speeds)| {
        positions[0].0 += speeds[0].0
    })
    .unwrap();
    h.record(&w, 4).unwrap();
    assert!(h.restore(&mut w, 1).is_err());
    h.restore(&mut w, 3).unwrap();
    assert_eq!(w.get::<Position>(row), Some(&Position(7)));
    let copied = w.clone_world().unwrap();
    assert!(h.record(&copied, 5).is_err());
    h.restore(&mut w, 2).unwrap();
    assert_eq!(w.get::<Position>(row), Some(&Position(0)));
    w.get_mut::<Speed>(row).unwrap().0 = 3;
    q.each(&mut w, |(mut p, s)| p.0 += s.0).unwrap();
    h.record(&w, 3).unwrap();
    assert!(h.restore(&mut w, 4).is_err());
    assert_eq!(w.get::<Position>(row), Some(&Position(3)));
}

#[test]
fn restore_follows_exact_owners_after_migration_and_never_resurrects_rows_or_cells() {
    let mut w = World::new();
    let rows = w
        .spawn_batch((0..9).map(|i| (Position(i), Speed(2 * i))))
        .unwrap();
    let mut h = History::new(2).unwrap();
    h.track::<Position>(&mut w).unwrap();
    h.track::<Speed>(&mut w).unwrap();
    h.record(&w, 7).unwrap();
    w.set_shared(rows[1], Shared(Partition(4))).unwrap();
    w.set_shared(rows[6], Shared(Partition(4))).unwrap();
    assert_eq!(w.despawn_shared(&Shared(Partition(4))), 2);
    w.remove::<Speed>(rows[4]).unwrap();
    let recycled = w.spawn((Position(-10), Speed(-20))).unwrap();
    w.trim_tables(0);
    let mut q = QueryState::<&mut Position>::new(&mut w).unwrap();
    q.each(&mut w, |mut p| p.0 += 1).unwrap();
    let report = h.restore(&mut w, 7).unwrap();
    assert_eq!((report.written, report.skipped), (13, 5));
    for (i, row) in rows.iter().copied().enumerate() {
        if i == 1 || i == 6 {
            assert!(!w.contains(row));
            continue;
        }
        assert_eq!(w.get::<Position>(row), Some(&Position(i as i32)));
        assert_eq!(
            w.get::<Speed>(row).map(|s| s.0),
            (i != 4).then_some(2 * i as i32)
        );
    }
    assert_eq!(w.get::<Position>(recycled), Some(&Position(-9)));
}

#[derive(Clone, Component, tessera_ecs::Reflect)]
#[component(reflect, storage = "sparse")]
struct Notes {
    label: String,
}
#[derive(Clone, Component)]
#[component(storage = "toggle")]
struct Marked;

#[test]
fn structural_history_uses_live_dense_and_sparse_addition_times() {
    let mut w = World::new();
    w.track_added::<Position>().unwrap();
    w.track_added::<Notes>().unwrap();
    let note = || Notes {
        label: String::new(),
    };
    let rows = w
        .spawn_batch((0..16).map(|i| (Position(i), note())))
        .unwrap();
    let dense_tick = w.tick();
    for group in 1..=4 {
        w.advance_tick();
        w.begin_undo().unwrap();
        for &e in &rows {
            w.remove::<Notes>(e).unwrap();
            w.insert(e, note()).unwrap();
            w.set_shared(e, Shared(Partition(group))).unwrap();
        }
        assert_eq!(w.end_undo().unwrap(), rows.len());
    }
    let sparse_tick = w.tick();
    for redo in [false, true] {
        for _ in 0..4 {
            w.advance_tick();
            assert!(if redo { w.redo() } else { w.undo() }.unwrap());
            for &e in &rows {
                assert_eq!(w.added_tick::<Position>(e), Some(dense_tick));
                assert_eq!(w.added_tick::<Notes>(e), Some(sparse_tick));
            }
        }
    }
    w.begin_undo().unwrap();
    let revived = w.spawn((Position(5), note())).unwrap();
    w.end_undo().unwrap();
    assert!(w.undo().unwrap());
    let revived_tick = w.advance_tick();
    assert!(w.redo().unwrap());
    assert_eq!(w.added_tick::<Position>(revived), Some(revived_tick));
    assert_eq!(w.added_tick::<Notes>(revived), Some(revived_tick));
}

#[test]
fn undo_captures_owned_data_and_membership_once_across_normal_edit_paths() {
    use tessera_ecs::Value;
    let mut w = World::new();
    w.track_added::<Position>().unwrap();
    let e = w
        .spawn((
            Position(1),
            Notes {
                label: "before".into(),
            },
            Marked,
        ))
        .unwrap();
    w.set_shared(e, Shared(Partition(17))).unwrap();
    w.set_name(e, "before").unwrap();
    let uid = w.uid(e).unwrap();
    let added = w.added_tick::<Position>(e).unwrap();
    let notes = w.registry().find::<Notes>().unwrap();
    let field = w.path_handle(notes, "label").unwrap();
    w.advance_tick();
    w.begin_undo().unwrap();
    assert!(w.begin_undo().is_err());
    assert!(w.undo().is_err());
    w.get_mut::<Position>(e).unwrap().0 = 2;
    w.write(e, &field, Value::String("after")).unwrap();
    w.remove::<Marked>(e).unwrap();
    w.set_shared(e, Shared(Partition(21))).unwrap();
    w.set_name(e, "after").unwrap();
    assert_eq!(w.end_undo().unwrap(), 1);
    w.trim_tables(0);
    assert!(w.undo().unwrap());
    assert_eq!(w.resolve(uid), Some(e));
    assert_eq!(w.get::<Position>(e), Some(&Position(1)));
    assert_eq!(w.get::<Notes>(e).unwrap().label, "before");
    assert!(w.get::<Marked>(e).is_some());
    assert_eq!(w.shared::<Partition>(e), Some(&Shared(Partition(17))));
    assert_eq!(w.lookup_path("before"), Some(e));
    assert_eq!(w.added_tick::<Position>(e), Some(added));
    assert_eq!(w.changed_tick::<Position>(e), Some(w.tick()));
    assert!(!w.clone_world().unwrap().undo().unwrap());
    w.begin_undo().unwrap();
    w.get_mut::<Position>(e).unwrap().0 = 9;
    assert!(w.cancel_undo().unwrap());
    assert!(w.redo().unwrap());
    assert_eq!(w.get::<Position>(e), Some(&Position(2)));
    assert_eq!(w.get::<Notes>(e).unwrap().label, "after");
    assert!(w.get::<Marked>(e).is_none());
    assert_eq!(w.lookup_path("after"), Some(e));
}

#[test]
fn ownership_cascade_restores_exact_handles_and_indices_before_observers_run() {
    use tessera_ecs::{ChildOf, On, Relation};
    enum Watches {}
    impl Relation for Watches {}
    let mut w = World::new();
    let parent = w.spawn_empty();
    let kids = w.spawn_batch((0..100).map(|i| (Position(i),))).unwrap();
    let observer = w.spawn_empty();
    for &e in &kids {
        w.relate::<ChildOf>(e, parent).unwrap();
    }
    w.relate::<Watches>(observer, kids[0]).unwrap();
    w.set_name(parent, "parent").unwrap();
    w.set_name(kids[0], "child").unwrap();
    let uid = w.uid(parent).unwrap();
    w.begin_undo().unwrap();
    w.get_mut::<Position>(kids[1]).unwrap().0 = -1;
    w.end_undo().unwrap();
    w.begin_undo().unwrap();
    assert!(w.despawn(parent));
    assert_eq!(w.end_undo().unwrap(), 102);
    let fresh = w.spawn_batch((0..128).map(|_| (Speed(4),))).unwrap();
    let child = kids[0];
    w.observe::<Position>(On::Add, move |world, _| {
        assert_eq!(world.resolve(uid), Some(parent));
        assert_eq!(world.target::<ChildOf>(child), Some(parent));
        assert_eq!(world.target::<Watches>(observer), Some(child));
    });
    assert!(w.undo().unwrap());
    assert_eq!(w.related_to::<ChildOf>(parent).iter().count(), 100);
    assert_eq!(w.lookup_path("parent/child"), Some(child));
    for e in fresh {
        assert_eq!(w.get::<Speed>(e), Some(&Speed(4)));
    }
    assert!(w.undo().unwrap());
    assert_eq!(w.get::<Position>(kids[1]), Some(&Position(1)));
    assert!(w.redo().unwrap());
    assert!(w.redo().unwrap());
    assert!(!w.contains(parent));
    w.set_undo_capacity(1).unwrap();
    assert!(w.undo().unwrap());
    assert!(w.contains(parent));
    w.begin_undo().unwrap();
    w.set_name(parent, "different").unwrap();
    w.end_undo().unwrap();
    assert!(!w.redo().unwrap());
    w.clear_undo().unwrap();
    assert!(!w.undo().unwrap());
}

#[test]
fn query_schedule_and_rollback_edits_share_the_same_capture_boundary() {
    use tessera_ecs::{Query, Schedule, With};
    let mut w = World::new();
    let e = w.spawn((Position(4), Marked)).unwrap();
    let other = w.spawn((Position(3),)).unwrap();
    let mut history = History::new(2).unwrap();
    history.track::<Position>(&mut w).unwrap();
    history.record(&w, 1).unwrap();
    let mut q = QueryState::<&mut Position, With<Marked>>::new(&mut w).unwrap();
    let mut s = Schedule::new();
    s.add(
        &mut w,
        "move",
        |mut q: Query<'_, &mut Position, With<Marked>>| {
            q.each(|mut p| p.0 += 3);
        },
    )
    .unwrap();
    w.begin_undo().unwrap();
    s.run(&mut w).unwrap();
    q.each_in(&mut w, &[e, e, other], |mut p| p.0 += 1).unwrap();
    assert_eq!(w.end_undo().unwrap(), 1);
    assert_eq!(w.get::<Position>(e), Some(&Position(9)));
    assert!(w.undo().unwrap());
    assert_eq!(w.get::<Position>(e), Some(&Position(4)));
    assert!(w.redo().unwrap());
    w.begin_undo().unwrap();
    history.restore(&mut w, 1).unwrap();
    assert_eq!(w.end_undo().unwrap(), 2);
    assert!(w.undo().unwrap());
    assert_eq!(w.get::<Position>(e), Some(&Position(9)));
}

#[test]
fn undo_rejects_new_dependents_and_name_conflicts_atomically() {
    use tessera_ecs::ChildOf;
    let mut w = World::new();
    let previous = w.spawn((Position(1),)).unwrap();
    w.set_name(previous, "taken").unwrap();
    w.begin_undo().unwrap();
    let parent = w.spawn_empty();
    w.set_name(previous, "new").unwrap();
    w.get_mut::<Position>(previous).unwrap().0 = 2;
    w.end_undo().unwrap();
    let late = w.spawn_empty();
    w.relate::<ChildOf>(late, parent).unwrap();
    assert!(w.undo().is_err());
    assert!(w.contains(parent));
    assert_eq!(w.get::<Position>(previous), Some(&Position(2)));
    w.unrelate::<ChildOf>(late, parent).unwrap();
    w.set_name(late, "taken").unwrap();
    assert!(w.undo().is_err());
    w.clear_name(late);
    assert!(w.undo().unwrap());
    assert_eq!(w.lookup_path("taken"), Some(previous));
    assert_eq!(w.get::<Position>(previous), Some(&Position(1)));
    assert!(!w.contains(parent));
}

#[test]
fn undo_redo_of_reciprocal_scene_edges_survives_entering_play() {
    use tessera_ecs::{LoadOptions, Relation};
    enum Partner {}
    impl Relation for Partner {
        const EXCLUSIVE: bool = true;
        const SYMMETRIC: bool = true;
    }
    let mut source = World::new();
    source.persist_relation::<Partner>().unwrap();
    let left = source.spawn_empty();
    let right = source.spawn_empty();
    source.relate::<Partner>(left, right).unwrap();
    let mut edit = World::new();
    edit.persist_relation::<Partner>().unwrap();
    let a = edit
        .load_with(
            &source.save_scene(&[left]).unwrap(),
            LoadOptions {
                keep_external: true,
                ..Default::default()
            },
        )
        .unwrap()[0];
    let b = edit.load(&source.save_scene(&[right]).unwrap()).unwrap()[0];
    let assert_play = |edit: &World, linked: bool| {
        let mut play = World::new();
        play.merge(edit.clone_world().unwrap()).unwrap();
        let a = play.resolve(source.uid(left).unwrap()).unwrap();
        let b = play.resolve(source.uid(right).unwrap()).unwrap();
        assert_eq!(play.target::<Partner>(a), linked.then_some(b));
        assert_eq!(play.target::<Partner>(b), linked.then_some(a));
    };
    edit.begin_undo().unwrap();
    edit.unrelate::<Partner>(a, b).unwrap();
    assert_eq!(edit.end_undo().unwrap(), 2);
    assert_play(&edit, false);
    assert!(edit.undo().unwrap());
    assert_play(&edit, true);
    assert!(edit.redo().unwrap());
    assert_play(&edit, false);
}

#[test]
fn stats_count_live_cells_and_shared_keys_across_physical_tables() {
    let mut w = World::new();
    let a = w.spawn((Position(1), Marked)).unwrap();
    let b = w
        .spawn((
            Position(2),
            Speed(3),
            Notes {
                label: "heap".into(),
            },
        ))
        .unwrap();
    let c = w.spawn((Position(3),)).unwrap();
    for e in [a, b] {
        w.set_shared(e, Shared(Partition(7))).unwrap();
    }
    w.set_shared(c, Shared(Partition(8))).unwrap();
    let stats = w.stats();
    assert_eq!((stats.entities, stats.partitions), (3, 2));
    assert_eq!(stats.tables.iter().map(|t| t.rows).sum::<usize>(), 3);
    let component = |id| stats.components.iter().find(|c| c.component == id).unwrap();
    let pos = component(w.registry().find::<Position>().unwrap());
    assert_eq!(
        (pos.rows, pos.tables, pos.bytes),
        (3, 3, 3 * size_of::<Position>())
    );
    let section = component(w.registry().find::<Shared<Partition>>().unwrap());
    assert_eq!(
        (section.rows, section.tables, section.bytes),
        (3, 3, 2 * size_of::<Partition>())
    );
    let tag = component(w.registry().find::<Marked>().unwrap());
    assert_eq!((tag.rows, tag.tables, tag.bytes), (1, 1, 8));
    let sparse = component(w.registry().find::<Notes>().unwrap());
    assert_eq!(
        (sparse.rows, sparse.tables, sparse.bytes),
        (
            1,
            1,
            // One owner and two reverse-directory slots, each stored as a u32.
            size_of::<Notes>() + 3 * size_of::<u32>()
        )
    );
    assert_eq!(stats.counters.spawns, 3);
}

#[test]
fn revised_inputs_after_rewind_match_independent_integration() {
    fn advance(w: &mut World, row: tessera_ecs::Entity, acceleration: i32) {
        w.get_mut::<Speed>(row).unwrap().0 += acceleration;
        let speed = w.get::<Speed>(row).unwrap().0;
        w.get_mut::<Position>(row).unwrap().0 += speed;
        w.advance_tick();
    }
    let mut w = World::new();
    let e = w.spawn((Position(7), Speed(4))).unwrap();
    let mut fresh = World::new();
    let other = fresh.spawn((Position(7), Speed(4))).unwrap();
    let mut h = History::new(4).unwrap();
    h.track::<Position>(&mut w).unwrap();
    h.track::<Speed>(&mut w).unwrap();
    for (frame, input) in [1, -3, 2, 8].into_iter().enumerate() {
        advance(&mut w, e, input);
        h.record(&w, frame as u64).unwrap();
    }
    h.restore(&mut w, 1).unwrap();
    for input in [1, -3] {
        advance(&mut fresh, other, input);
    }
    for (frame, input) in [9, -4, 1].into_iter().enumerate() {
        advance(&mut w, e, input);
        advance(&mut fresh, other, input);
        h.record(&w, frame as u64 + 2).unwrap();
        assert_eq!(w.get::<Position>(e), fresh.get::<Position>(other));
        assert_eq!(w.get::<Speed>(e), fresh.get::<Speed>(other));
    }
}

#[test]
fn a_later_parent_or_uid_collision_keeps_the_entire_undo_available() {
    use tessera_ecs::ChildOf;
    let mut w = World::new();
    let parent = w.spawn_empty();
    let child = w.spawn_empty();
    w.relate::<ChildOf>(child, parent).unwrap();
    w.begin_undo().unwrap();
    w.unrelate::<ChildOf>(child, parent).unwrap();
    w.end_undo().unwrap();
    w.relate::<ChildOf>(parent, child).unwrap();
    assert!(w.undo().is_err());
    assert_eq!(w.target::<ChildOf>(parent), Some(child));
    w.unrelate::<ChildOf>(parent, child).unwrap();
    assert!(w.undo().unwrap());
    let scene = w.save_scene(&[parent, child]).unwrap();
    w.begin_undo().unwrap();
    w.despawn(parent);
    w.end_undo().unwrap();
    let replacements = w.load(&scene).unwrap();
    assert!(w.undo().is_err());
    for &e in &replacements {
        assert!(w.contains(e));
    }
    for e in replacements {
        w.despawn(e);
    }
    assert!(w.undo().unwrap());
    assert_eq!(w.target::<ChildOf>(child), Some(parent));
}

#[test]
fn transfer_transactions_restore_surviving_and_cascaded_sources() {
    use tessera_ecs::{ChildOf, Relation};
    enum Tracks {}
    impl Relation for Tracks {}
    let mut src = World::new();
    let mut dest = World::new();
    let root = src.spawn_empty();
    let child = src.spawn((Position(3),)).unwrap();
    let tracker = src.spawn_empty();
    src.relate::<ChildOf>(child, root).unwrap();
    src.relate::<Tracks>(tracker, root).unwrap();
    dest.begin_undo().unwrap();
    src.begin_undo().unwrap();
    let moved = src.move_to(&mut dest, &[root]).unwrap()[0];
    assert_eq!(src.end_undo().unwrap(), 3);
    assert_eq!(dest.end_undo().unwrap(), 1);
    assert!(dest.undo().unwrap());
    assert!(src.undo().unwrap());
    assert_eq!(src.target::<ChildOf>(child), Some(root));
    assert_eq!(
        src.related_to::<Tracks>(root).iter().collect::<Vec<_>>(),
        vec![tracker]
    );
    assert!(!dest.contains(moved));
}

#[test]
fn runtime_fields_preserve_byte_payloads_and_report_declared_storage() {
    use tessera_ecs::{
        DynamicBundle, Value,
        reflect::{RuntimeField, RuntimeSchema, RuntimeType},
    };
    let mut w = World::new();
    let id = w
        .reflect_dynamic(
            "RuntimeHealth",
            RuntimeSchema {
                size: 4,
                align: 4,
                root: RuntimeType::Struct(vec![RuntimeField {
                    name: "hp".into(),
                    offset: 0,
                    kind: RuntimeType::U32,
                }]),
            },
        )
        .unwrap();
    let mut b = DynamicBundle::new(&w);
    b.push_bytes(&mut w, id, &7u32.to_ne_bytes()).unwrap();
    let row = w.spawn_dynamic(b).unwrap();
    let hp = w.path_handle(id, "hp").unwrap();
    w.begin_undo().unwrap();
    w.write(row, &hp, Value::U32(18)).unwrap();
    w.end_undo().unwrap();
    assert!(w.undo().unwrap());
    assert_eq!(w.read(row, &hp), Some(Value::U32(7)));
    assert!(w.redo().unwrap());
    assert_eq!(w.read(row, &hp), Some(Value::U32(18)));
    let stats = w.stats();
    let c = stats.components.iter().find(|c| c.component == id).unwrap();
    assert_eq!((c.rows, c.tables, c.bytes), (1, 1, 4));
}

#[test]
fn rejected_edits_leave_redo_and_prior_touches_intact() {
    use tessera_ecs::{ChildOf, Value};
    let mut w = World::new();
    let root = w.spawn_empty();
    let unrelated = w.spawn_empty();
    let child = w.spawn((Notes { label: "a".into() },)).unwrap();
    w.set_name(unrelated, "same").unwrap();
    w.relate::<ChildOf>(child, root).unwrap();
    w.set_name(child, "same").unwrap();
    let field = w
        .path_handle(w.registry().find::<Notes>().unwrap(), "label")
        .unwrap();
    w.begin_undo().unwrap();
    w.write(child, &field, Value::String("b")).unwrap();
    assert!(w.write(child, &field, Value::I32(5)).is_err());
    assert_eq!(w.end_undo().unwrap(), 1);
    assert!(w.undo().unwrap());
    w.begin_undo().unwrap();
    assert!(w.unrelate::<ChildOf>(child, root).is_err());
    assert!(w.write(child, &field, Value::Bool(false)).is_err());
    assert_eq!(w.end_undo().unwrap(), 0);
    assert!(w.redo().unwrap());
    assert_eq!(w.get::<Notes>(child).unwrap().label, "b");
}

#[test]
fn undo_preserves_prefab_requirements_for_instances_outside_the_step() {
    use tessera_ecs::{InstanceOf, Prefab};
    let mut w = World::new();
    let base = w.spawn_empty();
    w.begin_undo().unwrap();
    w.insert(base, Prefab).unwrap();
    w.end_undo().unwrap();
    let instance = w.instantiate(base).unwrap();
    assert!(w.undo().is_err());
    assert!(w.get::<Prefab>(base).is_some());
    assert_eq!(w.target::<InstanceOf>(instance), Some(base));
    w.despawn(instance);
    assert!(w.undo().unwrap());
    assert!(w.get::<Prefab>(base).is_none());
    assert!(w.redo().unwrap());
    let other = w.spawn_empty();
    w.relate::<InstanceOf>(other, base).unwrap();
    w.begin_undo().unwrap();
    w.unrelate::<InstanceOf>(other, base).unwrap();
    w.end_undo().unwrap();
    w.remove::<Prefab>(base).unwrap();
    assert!(w.undo().is_err());
    assert!(w.target::<InstanceOf>(other).is_none());
    w.insert(base, Prefab).unwrap();
    assert!(w.undo().unwrap());
    assert_eq!(w.target::<InstanceOf>(other), Some(base));
}

#[test]
fn undoing_a_transfer_restores_the_unremapped_source_link() {
    #[derive(Clone)]
    struct Link(tessera_ecs::Entity);
    impl Component for Link {
        const REMAP: Option<tessera_ecs::EntityRemapper<Self>> = Some(|link, map| {
            link.0 = map(link.0);
            Ok(())
        });
    }
    let mut src = World::new();
    let mut dest = World::new();
    let a = src.spawn((Position(1),)).unwrap();
    let b = src.spawn((Link(a),)).unwrap();
    dest.begin_undo().unwrap();
    src.begin_undo().unwrap();
    let moved = src.move_to(&mut dest, &[b, a]).unwrap();
    assert_eq!(dest.get::<Link>(moved[0]).unwrap().0, moved[1]);
    src.end_undo().unwrap();
    dest.end_undo().unwrap();
    assert!(dest.undo().unwrap());
    assert!(src.undo().unwrap());
    assert_eq!(src.get::<Link>(b).unwrap().0, a);
    assert_eq!(src.get::<Position>(a), Some(&Position(1)));
}
