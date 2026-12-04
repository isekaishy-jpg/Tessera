//! Public-path storage invariants under structural changes, cloning and regrouping.

use std::alloc::Layout;
use std::any::TypeId;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tessera_ecs::reflect::{Record, RegisterComponent};
use tessera_ecs::*;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Position(i32);

impl Component for Position {}

#[derive(Clone)]
struct Label(String);

impl Component for Label {}

#[derive(Clone, Debug, PartialEq)]
struct Effect(i32);

impl Component for Effect {
    const STORAGE: Storage = Storage::Sparse;
}

#[derive(Clone)]
struct Hidden;

impl Component for Hidden {
    const STORAGE: Storage = Storage::Toggle;
}

#[test]
fn reflection_registration_is_tied_to_the_stored_component() {
    #[derive(Clone, Reflect)]
    struct Weight(u32);

    impl Component for Weight {
        const REFLECT: Option<RegisterComponent<Self>> = Some(RegisterComponent::AUTO);
    }

    #[derive(Clone, Component, Reflect)]
    #[component(reflect)]
    struct Speed(u32);

    let mut world = World::new();
    let pair = world.spawn((Weight(3), Speed(4))).unwrap();
    assert_eq!(world.get::<Weight>(pair).unwrap().0, 3);
    assert_eq!(world.get::<Speed>(pair).unwrap().0, 4);
    assert_eq!(
        world.reflected_component(Weight::stable_name()),
        world.registry().find::<Weight>()
    );
    assert_eq!(
        world.reflected_component(Speed::stable_name()),
        world.registry().find::<Speed>()
    );

    let mut other = World::new();
    let existing = other.spawn((Position(1),)).unwrap();
    assert!(other.insert(existing, Weight(7)).unwrap().is_none());
    assert_eq!(other.insert(existing, Weight(9)).unwrap().unwrap().0, 7);
    assert_eq!(other.get::<Weight>(existing).unwrap().0, 9);
    assert_eq!(other.get::<Position>(existing), Some(&Position(1)));
}

#[test]
fn configured_shared_groups_survive_reflection_enrollment() {
    #[derive(Clone, Component, Reflect)]
    #[component(reflect)]
    struct Tint(u32);

    for observed in [false, true] {
        let mut world = World::new();
        if observed {
            world.observe::<Tint>(On::Add, |world, row| {
                assert!(world.shared::<u16>(row).is_some());
                assert_eq!(world.shared::<u8>(row).unwrap().0, 7);
            });
        }
        let mut writer = world.dynamic_spawner();
        writer.group(Shared(3u16));
        writer.group(Shared(7u8));
        let tint = writer.key::<Tint>().unwrap();
        let mut rows = Vec::new();
        for i in 0..3 {
            if i == 2 {
                writer.group(Shared(8u16));
            }
            writer.write(tint, Tint(i)).unwrap();
            rows.push(writer.spawn());
        }
        for (i, (row, expected)) in rows.into_iter().zip([3, 3, 8]).enumerate() {
            assert_eq!(world.shared::<u16>(row).unwrap().0, expected);
            assert_eq!(world.shared::<u8>(row).unwrap().0, 7);
            assert_eq!(world.get::<Tint>(row).unwrap().0, i as u32);
        }
    }
}

#[test]
fn mixed_tuples_publish_their_own_values_and_prefab_markers_before_notification() {
    let mut world = World::new();
    world.insert_resource(Vec::<(Entity, i32, bool, bool)>::new());
    world.observe::<Position>(On::Add, |world, entity| {
        let position = world.get::<Position>(entity).unwrap().0;
        assert_eq!(world.get::<Effect>(entity), Some(&Effect(position * 2)));
        assert_eq!(
            world.changed_tick::<Position>(entity),
            Some(world.change_tick())
        );
        assert_eq!(
            world.changed_tick::<Effect>(entity),
            Some(world.change_tick())
        );
        let prefab = world.get::<Prefab>(entity).is_some();
        let disabled = world.get::<Disabled>(entity).is_some();
        world
            .resource_mut::<Vec<(Entity, i32, bool, bool)>>()
            .unwrap()
            .push((entity, position, prefab, disabled));
    });
    let single = world.spawn((Position(1), Effect(2))).unwrap();
    world.advance_change_tick();
    let batch = world
        .spawn_batch((2..4).map(|n| (Position(n), Effect(n * 2))))
        .unwrap();
    let definition = world.spawn_prefab((Position(4), Effect(8))).unwrap();
    assert_eq!(
        world.resource::<Vec<(Entity, i32, bool, bool)>>().unwrap(),
        &[
            (single, 1, false, false),
            (batch[0], 2, false, false),
            (batch[1], 3, false, false),
            (definition, 4, true, true),
        ]
    );
}

#[test]
fn structural_counts_distinguish_movement_from_entity_lifetime() {
    let mut w = World::new();
    let start = w.counters();
    assert_eq!(start.tables_created, 1);
    let ticket = w.reserve();
    let empty = w.materialize(ticket).unwrap();
    let rows = w.spawn_batch((0..3).map(|i| (Position(i),))).unwrap();
    let mut spawner = w.dynamic_spawner();
    spawner.group(Shared(Partition(1)));
    let grouped = spawner.spawn();
    assert_eq!(w.counters().spawns, 5);
    w.insert(empty, Position(9)).unwrap();
    w.insert(empty, Position(10)).unwrap();
    w.insert(empty, Hidden).unwrap();
    w.set_shared(rows[0], Shared(Partition(1))).unwrap();
    let mut other = World::new();
    w.move_to(&mut other, &rows[1..2]).unwrap();
    assert_eq!(other.counters().spawns, 0);
    assert_eq!(w.counters().moves, 3);
    let copy = w.clone_world().unwrap();
    assert_eq!(copy.counters().moves, 0);
    assert_eq!(copy.counters().spawns, 0);
    assert_eq!(w.despawn_shared(&Shared(Partition(1))), 2);
    assert!(!w.despawn(grouped));
    w.despawn(empty);
    assert_eq!(w.counters().despawns, 3);
    let before_trim = w.counters();
    w.trim_tables(0);
    assert_eq!(w.counters(), before_trim);
    assert_eq!(w.len(), 1);
    assert_eq!(other.len(), 1);
}

#[test]
fn replacement_hooks_receive_old_values_without_reporting_membership_loss() {
    let mut w = World::new();
    let e = w.spawn((Position(2), Effect(3), Hidden)).unwrap();
    w.track_removed::<Position>();
    w.track_removed::<Effect>();
    w.track_removed::<Hidden>();
    let calls = Arc::new(AtomicUsize::new(0));
    let log = calls.clone();
    w.on_remove::<Position>(move |_, p| {
        assert_eq!(p.0, 2);
        log.fetch_add(1, Ordering::Relaxed);
    });
    let log = calls.clone();
    w.on_remove::<Effect>(move |_, p| {
        assert_eq!(p.0, 3);
        log.fetch_add(1, Ordering::Relaxed);
    });
    let log = calls.clone();
    w.on_remove::<Hidden>(move |_, _| {
        log.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(w.insert(e, Position(4)).unwrap(), Some(Position(2)));
    assert_eq!(w.insert(e, Effect(5)).unwrap(), Some(Effect(3)));
    assert!(w.insert(e, Hidden).unwrap().is_some());
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    w.on_remove::<Position>(|_, old| {
        assert_eq!(old.0, 4);
        panic!("replacement");
    });
    assert!(catch_unwind(AssertUnwindSafe(|| w.insert(e, Position(11)))).is_err());
    assert_eq!(w.get::<Position>(e), Some(&Position(11)));
    assert!(w.removed::<Position>().is_empty());
    assert!(w.removed::<Effect>().is_empty());
    assert!(w.removed::<Hidden>().is_empty());
}

#[test]
fn normal_lifecycle_preserves_rows_values_and_stamps() {
    let mut world = World::new();
    let rows = world
        .spawn_batch((0..128).map(|i| (Position(i), Label(i.to_string()))))
        .unwrap();
    world.track_added::<Effect>().unwrap();
    world.track_removed::<Effect>();
    let tick = world.advance_change_tick();
    for (i, &e) in rows.iter().enumerate() {
        world.insert(e, Effect(i as i32)).unwrap();
        world.insert(e, Hidden).unwrap();
        assert_eq!(world.added_tick::<Effect>(e), Some(tick));
    }
    world.advance_change_tick();
    let e = rows[51];
    assert_eq!(world.get_mut::<Position>(e).unwrap().0, 51);
    assert_eq!(
        world.changed_tick::<Position>(e),
        Some(ChangeTick::default())
    );
    world.get_mut::<Position>(e).unwrap().0 = -51;
    assert_eq!(world.changed_tick::<Position>(e), Some(world.change_tick()));
    assert_eq!(world.remove::<Label>(e).unwrap().0, "51");
    assert_eq!(world.remove::<Effect>(e), Some(Effect(51)));
    assert!(world.remove::<Hidden>(e).is_some());
    world.trim_tables(0);
    assert_eq!(world.removed::<Effect>(), &[e]);
    for (i, entity) in rows.iter().copied().enumerate() {
        if entity == e {
            continue;
        }
        assert_eq!(world.get::<Position>(entity), Some(&Position(i as i32)));
        assert_eq!(world.get::<Effect>(entity), Some(&Effect(i as i32)));
        assert_eq!(world.get::<Label>(entity).unwrap().0, i.to_string());
        assert!(world.get::<Hidden>(entity).is_some());
    }
    world.despawn(e);
    let ticket = world.reserve();
    let fresh = world.materialize(ticket).unwrap();
    assert!(world.get::<Position>(fresh).is_none());
    assert!(world.get::<Hidden>(fresh).is_none());
    world.clear_removed();
    assert!(world.removed::<Effect>().is_empty());
}

#[test]
fn shared_keys_compose_and_aggregates_belong_to_tables() {
    let mut world = World::new();
    let rows = world.spawn_batch((0..40).map(|i| (Position(i),))).unwrap();
    for (i, &e) in rows.iter().enumerate() {
        world
            .set_shared(e, Shared(Partition((i % 2) as u64)))
            .unwrap();
        world.set_shared(e, Shared((i % 4) as u8)).unwrap();
    }
    world.set_table_data(rows[0], TableData(17u32)).unwrap();
    assert_eq!(world.table_data::<u32>(rows[4]).unwrap().0, 17);
    assert!(world.table_data::<u32>(rows[2]).is_none());
    world.set_shared(rows[0], Shared(3u8)).unwrap();
    assert!(world.table_data::<u32>(rows[0]).is_none());
    assert_eq!(
        world.shared::<Partition>(rows[0]),
        Some(&Shared(Partition(0)))
    );
    let mut visited = Vec::new();
    world.each_with_shared::<u8>(|_, e| visited.extend_from_slice(e));
    assert_eq!(visited.len(), 40);
    assert_eq!(world.despawn_shared(&Shared(Partition(0))), 20);
    world.trim_tables(0);
    for &e in rows.iter().skip(1).step_by(2) {
        assert!(world.get::<Position>(e).is_some());
    }
}

#[test]
fn runtime_bundles_validate_before_spawning() {
    let mut w = World::new();
    let mut foreign = World::new();
    let id = w.register_dynamic("rgb", Layout::new::<[u8; 3]>()).unwrap();
    let mut b = DynamicBundle::new(&w);
    assert_eq!(
        b.push(&mut foreign, Position(1)),
        Err(StorageError::ForeignBundle)
    );
    assert!(foreign.registry().find::<Position>().is_none());
    b.push(&mut w, Position(15)).unwrap();
    assert!(b.push(&mut w, Position(0)).is_err());
    assert!(b.push_record(&mut w, id, Record::from(vec![1; 2])).is_err());
    b.push_record(&mut w, id, Record::from(vec![1, 2, 3]))
        .unwrap();
    let b = foreign.spawn_dynamic(b).err().unwrap();
    assert!(foreign.is_empty());
    let e = w.spawn_dynamic(b).ok().unwrap();
    assert_eq!(
        w.get_record(e, id),
        Some(Record::from(vec![1, 2, 3]).view())
    );
    assert_eq!(w.get::<Position>(e), Some(&Position(15)));
    assert!(w.spawn((Position(1), Position(2))).is_err());
    assert_eq!(w.len(), 1);
}

#[derive(Clone)]
struct Link(Entity);

impl Component for Link {
    const REMAP: Option<EntityRemapper<Self>> = Some(|link, map| {
        link.0 = map(link.0);
        Ok(())
    });
}

#[test]
fn snapshot_isolates_rows_and_remaps_live_component_links() {
    let mut w = World::new();
    let root = w.spawn((Label("edit".into()),)).unwrap();
    let child = w.spawn((Link(root), Effect(7), Hidden)).unwrap();
    let pending = w.reserve();
    w.set_shared(root, Shared(Partition(2))).unwrap();
    w.insert_resource(17u32);
    assert_eq!(
        w.clone_world().err(),
        Some(CloneError::Unclonable(TypeId::of::<u32>()))
    );
    w.insert_clone_resource(17u32);
    let mut play = w.clone_world().unwrap();
    let clone_root = play.resolve(w.uid(root).unwrap()).unwrap();
    let clone_child = play.resolve(w.uid(child).unwrap()).unwrap();
    assert_eq!(play.get::<Link>(clone_child).unwrap().0, clone_root);
    assert_eq!(
        play.shared::<Partition>(clone_root),
        Some(&Shared(Partition(2)))
    );
    assert!(play.get::<Hidden>(clone_child).is_some());
    assert!(!play.contains(pending.entity()));
    play.get_mut::<Label>(clone_root).unwrap().0.clear();
    play.remove::<Effect>(clone_child);
    assert_eq!(w.get::<Label>(root).unwrap().0, "edit");
    assert_eq!(w.get::<Effect>(child), Some(&Effect(7)));
}

#[test]
fn destruction_callbacks_see_owned_values_after_indices_are_consistent() {
    let mut w = World::new();
    let callbacks = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&callbacks);
    w.on_remove::<Label>(move |_, v| {
        seen.fetch_add(1, Ordering::Relaxed);
        if v.0 == "panic" {
            panic!("intentional callback panic");
        }
    });
    let panic_row = w.spawn((Label("panic".into()), Position(10))).unwrap();
    let keep = w.spawn((Label("keep".into()), Position(99))).unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| w.despawn(panic_row))).is_err());
    assert!(!w.contains(panic_row));
    assert_eq!(w.get::<Position>(keep), Some(&Position(99)));
    assert_eq!(w.remove::<Label>(keep).unwrap().0, "keep");
    assert_eq!(callbacks.load(Ordering::Relaxed), 2);
}

#[test]
fn mixed_edits_agree_with_a_per_entity_reference_map() {
    let mut w = World::new();
    let mut expected = HashMap::new();
    let mut slots: Vec<_> = (0..37).map(|_| w.spawn_empty()).collect();
    let mut rng = 19u32;
    for i in 0..600 {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let pos = (rng >> 8) as usize % slots.len();
        let e = slots[pos];
        match rng % 6 {
            0 | 1 => {
                w.insert(e, Position(i)).unwrap();
                expected.insert(e, i);
            }
            2 => {
                assert_eq!(w.remove::<Position>(e).map(|v| v.0), expected.remove(&e));
            }
            3 => {
                w.set_shared(e, Shared(Partition((rng % 7).into())))
                    .unwrap();
            }
            4 => {
                w.despawn(e);
                expected.remove(&e);
                slots[pos] = w.spawn_empty();
            }
            _ => w.trim_tables(1),
        }
        for &live in &slots {
            assert_eq!(
                w.get::<Position>(live).map(|v| v.0),
                expected.get(&live).copied()
            );
        }
    }
}

#[test]
fn inline_lists_spill_at_capacity() {
    let mut list = Buffer::<String, 2>::new();
    list.extend(["one".to_string(), "two".to_string()]);
    assert!(!list.spilled());
    list.push("three".into());
    assert!(list.spilled());
    let mut w = World::new();
    let e = w.spawn((list,)).unwrap();
    assert_eq!(w.get::<Buffer<String, 2>>(e).unwrap()[2], "three");
    let mut empty = Buffer::<String, 0>::new();
    empty.push("heap".into());
    assert!(empty.spilled());
}

#[test]
fn reusable_writer_validates_wide_runtime_shapes_and_keeps_keys_after_trim() {
    let mut w = World::new();
    let mut other = World::new();
    let foreign = other.dynamic_spawner().key::<Position>().unwrap();
    let layout = Layout::new::<u8>();
    let ids: Vec<_> = (0..70)
        .map(|i| w.register_dynamic(&format!("opaque{i}"), layout).unwrap())
        .collect();
    let (key, e) = {
        let mut writer = w.dynamic_spawner();
        let key = writer.key::<Position>().unwrap();
        assert!(writer.write(foreign, Position(1)).is_err());
        writer.write(key, Position(1)).unwrap();
        writer.clear();
        writer.write(key, Position(2)).unwrap();
        assert!(writer.write(key, Position(3)).is_err());
        for (i, &id) in ids.iter().enumerate() {
            writer
                .write_record(id, Record::from(vec![i as u8]))
                .unwrap();
        }
        assert!(writer.write_record(ids[1], Record::from(vec![99])).is_err());
        assert!(writer.write_record(ids[2], Record::from(vec![])).is_err());
        (key, writer.spawn())
    };
    assert_eq!(w.get::<Position>(e), Some(&Position(2)));
    for (i, &id) in ids.iter().enumerate() {
        assert_eq!(w.get_record(e, id).unwrap().bytes(), &[i as u8]);
    }
    w.despawn(e);
    w.trim_tables(0);
    let mut writer = w.dynamic_spawner();
    writer.write(key, Position(5)).unwrap();
    let fresh = writer.spawn();
    assert_eq!(w.get::<Position>(fresh), Some(&Position(5)));
}

#[test]
fn panicking_toggle_clone_preserves_all_membership_during_despawn() {
    struct Fragile;

    impl Clone for Fragile {
        fn clone(&self) -> Self {
            panic!("intentional clone failure")
        }
    }

    impl Component for Fragile {
        const STORAGE: Storage = Storage::Toggle;
    }

    let mut w = World::new();
    w.track_removed::<Fragile>();
    let unobserved = w.spawn((Effect(3), Fragile)).unwrap();
    assert!(w.despawn(unobserved));
    assert_eq!(w.removed::<Fragile>(), &[unobserved]);
    w.on_remove::<Fragile>(|_, _| {});
    let e = w.spawn((Effect(42), Fragile, Position(1))).unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| w.despawn(e))).is_err());
    assert_eq!(w.get::<Effect>(e), Some(&Effect(42)));
    assert_eq!(w.get::<Position>(e), Some(&Position(1)));
    assert!(w.get::<Fragile>(e).is_some());
}

#[test]
fn moves_remap_internal_links_and_preserve_identity_without_removal() {
    let mut source = World::new();
    let mut dest = World::new();
    dest.register::<Hidden>();
    let a = source.spawn((Position(3), Hidden)).unwrap();
    let b = source.spawn((Link(a), Effect(5))).unwrap();
    let uid = source.uid(a).unwrap();
    source.set_shared(a, Shared(Partition(3))).unwrap();
    source.on_remove::<Position>(|_, _| panic!("move triggered a removal hook"));
    let copy = source.clone_world().unwrap();
    let mut conflict = copy;
    assert!(matches!(
        source.move_to(&mut conflict, &[a]),
        Err(StorageError::DuplicateUid(_))
    ));
    assert!(matches!(
        source.move_to(&mut dest, &[a, a]),
        Err(StorageError::DuplicateEntity(_))
    ));
    let moved = source.move_to(&mut dest, &[b, a]).unwrap();
    assert!(source.is_empty());
    assert_eq!(dest.resolve(uid), Some(moved[1]));
    assert_eq!(dest.get::<Link>(moved[0]).unwrap().0, moved[1]);
    assert_eq!(dest.get::<Effect>(moved[0]), Some(&Effect(5)));
    assert!(dest.get::<Hidden>(moved[1]).is_some());
    assert_eq!(
        dest.shared::<Partition>(moved[1]),
        Some(&Shared(Partition(3)))
    );
    assert!(dest.move_to(&mut source, &moved).is_ok());
}

/// Dense handle whose remapper always refuses.
#[derive(Clone, Debug, PartialEq)]
struct Refused(Entity);

impl Component for Refused {
    const REMAP: Option<EntityRemapper<Self>> = Some(|_, _| Err(ReflectError("refused".into())));
}

/// Sparse handle whose remapper always refuses.
#[derive(Clone, Debug, PartialEq)]
struct RefusedSparse(Entity);

impl Component for RefusedSparse {
    const STORAGE: Storage = Storage::Sparse;

    const REMAP: Option<EntityRemapper<Self>> = Some(|_, _| Err(ReflectError("refused".into())));
}

#[test]
fn a_refusing_remapper_fails_the_move_before_either_world_changes() {
    for sparse in [false, true] {
        let mut source = World::new();
        let mut dest = World::new();
        let a = source.spawn((Position(1),)).unwrap();
        let b = source.spawn((Position(2),)).unwrap();
        if sparse {
            source.insert(b, RefusedSparse(a)).unwrap();
        } else {
            source.insert(b, Refused(a)).unwrap();
        }
        let counters = (source.counters(), dest.counters());
        assert_eq!(
            source.move_to(&mut dest, &[a, b]),
            Err(StorageError::Reflection(ReflectError("refused".into())))
        );
        assert_eq!((source.counters(), dest.counters()), counters);
        assert_eq!((source.len(), dest.len()), (2, 0));
        assert_eq!(source.get::<Position>(a), Some(&Position(1)));
        assert_eq!(source.get::<Position>(b), Some(&Position(2)));
        if sparse {
            assert_eq!(source.get::<RefusedSparse>(b), Some(&RefusedSparse(a)));
            assert!(dest.registry().find::<RefusedSparse>().is_none());
        } else {
            assert_eq!(source.get::<Refused>(b), Some(&Refused(a)));
            assert!(dest.registry().find::<Refused>().is_none());
        }
        assert!(dest.registry().find::<Position>().is_none());
    }
}

#[test]
fn scalar_transfer_rebinds_cached_shapes_after_trim_and_preserves_irregular_uid_pages() {
    let mut a = World::new();
    let mut b = World::new();
    let gap = b.spawn((Label("retired".into()),)).unwrap();
    let rows = a.spawn_batch((0..530).map(|i| (Position(i),))).unwrap();
    let ids: Vec<_> = rows.iter().map(|&e| a.uid(e).unwrap()).collect();
    let mut moved = Vec::new();
    for i in (0..rows.len()).rev().step_by(2) {
        let e = a.move_to(&mut b, &rows[i..=i]).unwrap()[0];
        assert_eq!(b.resolve(ids[i]), Some(e));
        assert!(a.resolve(ids[i]).is_none());
        moved.push((i, e));
        if moved.len() == 2 {
            b.despawn(gap);
            b.trim_tables(0);
        }
        if moved.len() == 3 {
            a.trim_tables(0);
        }
    }
    let snapshot = b.clone_world().unwrap();
    for (i, e) in moved {
        assert_eq!(b.get::<Position>(e), Some(&Position(i as i32)));
        let copy = snapshot.resolve(ids[i]).unwrap();
        assert_eq!(snapshot.get::<Position>(copy), Some(&Position(i as i32)));
    }
    assert_eq!(a.len() + b.len(), rows.len());
}

/// Batch input over `0..4` that panics in `next()` at `fail_at` or when dropped.
struct Faulty {
    next: i32,
    fail_at: Option<i32>,
    fail_on_drop: bool,
}

impl Iterator for Faulty {
    type Item = (Position,);

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == 4 {
            return None;
        }
        if Some(self.next) == self.fail_at {
            panic!("intentional input failure");
        }
        self.next += 1;
        Some((Position(self.next - 1),))
    }
}

impl Drop for Faulty {
    fn drop(&mut self) {
        if self.fail_on_drop && !std::thread::panicking() {
            panic!("intentional input drop failure");
        }
    }
}

/// A failed input leaves rows, counters, observers and the open edit untouched.
fn assert_failed_batch_publishes_nothing(faulty: Faulty) {
    let mut w = World::new();
    let added = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&added);
    w.observe::<Position>(On::Add, move |_, _| {
        seen.fetch_add(1, Ordering::Relaxed);
    });
    w.spawn((Position(9),)).unwrap();
    let (len, counters, calls) = (w.len(), w.counters(), added.load(Ordering::Relaxed));
    w.begin_undo().unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| w.spawn_batch(faulty))).is_err());
    assert_eq!(w.end_undo().unwrap(), 0);
    assert_eq!((w.len(), w.counters()), (len, counters));
    assert_eq!(added.load(Ordering::Relaxed), calls);
    let rows = w.spawn_batch((0..3).map(|n| (Position(n),))).unwrap();
    let values: Vec<_> = rows
        .iter()
        .map(|&e| w.get::<Position>(e).unwrap().0)
        .collect();
    assert_eq!(values, [0, 1, 2]);
    assert_eq!(added.load(Ordering::Relaxed), calls + 3);
}

#[test]
fn a_batch_input_panicking_in_next_publishes_nothing() {
    assert_failed_batch_publishes_nothing(Faulty {
        next: 0,
        fail_at: Some(2),
        fail_on_drop: false,
    });
}

#[test]
fn a_batch_input_panicking_on_drop_publishes_nothing() {
    assert_failed_batch_publishes_nothing(Faulty {
        next: 0,
        fail_at: None,
        fail_on_drop: true,
    });
}

#[repr(align(128))]
#[derive(Clone)]
struct Aligned([u8; 128]);

impl Component for Aligned {}

#[test]
fn aligned_values_and_zst_destructors_survive_growth_and_trim() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone)]
    struct DropTag;

    impl Drop for DropTag {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Component for DropTag {}

    let mut w = World::new();
    let rows = w
        .spawn_batch((0..48).map(|i| (DropTag, Aligned([i; 128]))))
        .unwrap();
    for (i, &row) in rows.iter().enumerate() {
        w.insert(row, Position(i as i32)).unwrap();
        let p = w.get::<Aligned>(row).unwrap();
        assert_eq!(std::ptr::from_ref(p).addr() % 128, 0);
        assert_eq!(p.0[0], i as u8);
    }
    w.trim_tables(0);
    assert_eq!(DROPS.load(Ordering::Relaxed), 0);
    drop(w);
    assert_eq!(DROPS.load(Ordering::Relaxed), 48);
}

#[test]
fn despawn_hooks_see_dropless_values_and_run_before_destructors() {
    type Log = Arc<Mutex<Vec<String>>>;

    struct Noisy(Log);

    impl Clone for Noisy {
        fn clone(&self) -> Self {
            Self(self.0.clone())
        }
    }

    impl Drop for Noisy {
        fn drop(&mut self) {
            self.0.lock().unwrap().push("noisy dropped".into());
        }
    }

    impl Component for Noisy {}

    let log = Log::default();
    let mut w = World::new();
    let sink = log.clone();
    w.on_remove::<Position>(move |_, p| sink.lock().unwrap().push(format!("position {}", p.0)));
    let sink = log.clone();
    w.on_remove::<Effect>(move |_, e| sink.lock().unwrap().push(format!("effect {}", e.0)));
    let sink = log.clone();
    w.on_remove::<Noisy>(move |_, _| sink.lock().unwrap().push("noisy hook".into()));
    let e = w
        .spawn((Position(2), Effect(3), Noisy(log.clone())))
        .unwrap();
    assert!(w.despawn(e));
    let log = log.lock().unwrap();
    let at = |entry: &str| log.iter().position(|seen| seen == entry);
    assert!(at("position 2").is_some(), "{log:?}");
    assert!(at("effect 3").is_some(), "{log:?}");
    assert!(
        at("noisy hook").unwrap() < at("noisy dropped").unwrap(),
        "{log:?}"
    );
    assert_eq!(log.len(), 4, "{log:?}");
}

#[test]
fn changed_rows_are_visited_once_in_physical_order_for_dense_sparse_and_toggle_values() {
    let mut w = World::new();
    let plain = w.spawn_batch((0..40).map(|i| (Position(i),))).unwrap();
    let tagged = w
        .spawn_batch((40..80).map(|i| (Position(i), Label(i.to_string()))))
        .unwrap();
    let rows: Vec<Entity> = plain.iter().chain(&tagged).copied().collect();
    // Members join in reverse, so the store's slot order differs from physical order.
    let members: Vec<_> = rows.iter().step_by(3).copied().collect();
    for &e in members.iter().rev() {
        w.insert(e, Effect(0)).unwrap();
    }
    for &e in rows.iter().step_by(2).rev() {
        w.insert(e, Hidden).unwrap();
    }
    let last = w.change_tick();
    w.advance_change_tick();
    // Edits also land in reverse, so an order that followed writes would differ too.
    for (i, &e) in rows.iter().enumerate().rev() {
        if i % 5 == 0 {
            w.get_mut::<Position>(e).unwrap().0 += 1;
        }
        if i % 3 == 0 && i % 2 == 0 {
            w.get_mut::<Effect>(e).unwrap().0 = i as i32;
        }
        if i % 4 == 0 {
            assert!(w.insert(e, Hidden).unwrap().is_some());
        }
    }
    let mut physical = Vec::new();
    QueryState::<Entity, IncludeDisabled>::new(&mut w)
        .unwrap()
        .each(&mut w, |e| physical.push(e))
        .unwrap();
    let index = |e: &Entity| rows.iter().position(|r| r == e).unwrap();
    let mut dense = Vec::new();
    w.each_changed::<Position>(last, |e, _| dense.push(e));
    let expected: Vec<_> = physical
        .iter()
        .copied()
        .filter(|e| index(e) % 5 == 0)
        .collect();
    assert_eq!(dense, expected);
    let mut sparse = Vec::new();
    w.each_changed::<Effect>(last, |e, value| sparse.push((e, value.0)));
    let expected: Vec<_> = physical
        .iter()
        .copied()
        .filter(|e| index(e) % 6 == 0)
        .map(|e| (e, index(&e) as i32))
        .collect();
    assert_eq!(sparse, expected);
    let mut toggled = Vec::new();
    w.each_changed::<Hidden>(last, |e, _| toggled.push(e));
    let expected: Vec<_> = physical
        .iter()
        .copied()
        .filter(|e| index(e) % 4 == 0)
        .collect();
    assert_eq!(toggled, expected);
    let mut none = 0;
    w.each_changed::<Effect>(w.change_tick(), |_, _| none += 1);
    assert_eq!(none, 0);
}

#[test]
fn retired_dropless_values_still_reach_logs_and_observers() {
    let mut w = World::new();
    w.track_removed::<Position>();
    w.track_removed::<Effect>();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    w.observe::<Position>(On::Remove, move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let count = seen.clone();
    w.observe::<Effect>(On::Remove, move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let e = w.spawn((Position(1), Effect(2))).unwrap();
    assert!(w.despawn(e));
    assert_eq!(w.removed::<Position>(), &[e]);
    assert_eq!(w.removed::<Effect>(), &[e]);
    assert_eq!(seen.load(Ordering::Relaxed), 2);
}
