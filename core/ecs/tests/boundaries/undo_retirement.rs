//! A caught payload destructor leaves every retained step and recycled incarnation accounted for.

use crate::{Component, Entity, Reflect, Value, World};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
struct Payload(Arc<AtomicBool>);

impl Component for Payload {}

impl Drop for Payload {
    fn drop(&mut self) {
        assert!(!self.0.swap(false, Ordering::Relaxed), "retired payload");
    }
}

/// Produce three redo steps whose owners are all dead. The first evicted image is armable.
fn redo_branch() -> (World, [Entity; 3], Arc<AtomicBool>) {
    let mut world = World::new();
    let arm = Arc::new(AtomicBool::default());
    let owners = std::array::from_fn(|_| {
        world.begin_undo().unwrap();
        let e = world.spawn((Payload(arm.clone()),)).unwrap();
        world.end_undo().unwrap();
        e
    });
    for _ in owners {
        assert!(world.undo().unwrap());
    }
    (world, owners, arm)
}

/// Every discarded dead slot becomes reusable exactly once at its successor generation.
fn check_recycled(world: &mut World, owners: &[Entity]) {
    let mut got: Vec<_> = owners.iter().map(|_| world.spawn_empty()).collect();
    got.sort_by_key(|e| e.index());
    let mut expected = owners.to_vec();
    expected.sort_by_key(|e| e.index());
    for (new, old) in got.into_iter().zip(expected) {
        assert_eq!(
            (new.index(), new.generation()),
            (old.index(), old.generation() + 1)
        );
    }
}

#[test]
fn a_branch_commits_before_retired_redo_payloads_drop() {
    let (mut world, owners, arm) = redo_branch();
    world.begin_undo().unwrap();
    let branch = world.spawn_empty();
    arm.store(true, Ordering::Relaxed);
    assert!(catch_unwind(AssertUnwindSafe(|| world.end_undo())).is_err());
    let journal = world.journal.as_ref().unwrap();
    assert_eq!(journal.pins.len(), 1);
    assert_eq!(journal.pins[&branch], 1);
    assert!(journal.dead.is_empty());
    assert!(!world.redo().unwrap());
    assert!(world.undo().unwrap());
    assert!(!world.contains(branch));
    check_recycled(&mut world, &owners);
    assert!(world.redo().unwrap());
    assert!(world.contains(branch));
}

#[test]
fn capacity_and_clear_finish_recycling_before_payload_destruction() {
    for clear in [false, true] {
        let (mut world, owners, arm) = redo_branch();
        world.set_undo_capacity(3).unwrap();
        arm.store(true, Ordering::Relaxed);
        let interrupted = catch_unwind(AssertUnwindSafe(|| {
            if clear {
                world.clear_undo()
            } else {
                world.set_undo_capacity(1)
            }
        }));
        assert!(interrupted.is_err());
        let journal = world.journal.as_ref().unwrap();
        if clear {
            assert_eq!(journal.limit, 3);
            assert!(journal.pins.is_empty() && journal.dead.is_empty());
            assert!(!world.redo().unwrap());
            check_recycled(&mut world, &owners);
        } else {
            assert_eq!(journal.limit, 1);
            assert_eq!(journal.pins.len(), 1);
            assert_eq!(journal.pins[&owners[0]], 1);
            assert_eq!(journal.dead.len(), 1);
            assert!(world.redo().unwrap());
            assert!(world.contains(owners[0]));
            assert!(!world.redo().unwrap());
            check_recycled(&mut world, &owners[1..]);
        }
    }
}

#[test]
fn rejected_reflection_unpins_its_capture_before_dropping_it() {
    #[derive(Clone, Component, Reflect)]
    #[component(reflect)]
    struct Number(i32);

    let mut world = World::new();
    let arm = Arc::new(AtomicBool::default());
    let e = world.spawn((Number(3), Payload(arm.clone()))).unwrap();
    let id = world.reflect::<Number>().unwrap();
    let path = world.path_handle(id, "0").unwrap();
    world.begin_undo().unwrap();
    arm.store(true, Ordering::Relaxed);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            world.write(e, &path, Value::Bool(true))
        }))
        .is_err()
    );
    let journal = world.journal.as_ref().unwrap();
    assert!(journal.pins.is_empty());
    assert!(journal.active.as_ref().unwrap().indices.is_empty());
    assert_eq!(world.end_undo().unwrap(), 0);
    assert_eq!(world.get::<Number>(e).unwrap().0, 3);
    assert!(world.despawn(e));
    check_recycled(&mut world, &[e]);
}
