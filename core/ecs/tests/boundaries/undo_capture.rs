//! A compound edit publishes its history only after all application-owned images exist.

use crate::{Component, World};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct Sample(Arc<AtomicBool>);
impl Component for Sample {}
impl Clone for Sample {
    fn clone(&self) -> Self {
        assert!(!self.0.load(Ordering::Relaxed), "injected capture failure");
        Self(self.0.clone())
    }
}

#[test]
fn retirement_captures_transitive_sources_before_either_world_changes() {
    use crate::{ChildOf, Relation, Shared};
    enum Refers {}
    impl Relation for Refers {}
    let mut world = World::new();
    let mut destination = World::new();
    let [root, child, leaf] = std::array::from_fn(|_| world.spawn_empty());
    let switch = Arc::new(AtomicBool::new(true));
    let neighbor = world.spawn((Sample(switch.clone()),)).unwrap();
    world.set_shared(root, Shared(3u8)).unwrap();
    world.relate::<ChildOf>(child, root).unwrap();
    world.relate::<ChildOf>(leaf, child).unwrap();
    world.relate::<Refers>(neighbor, leaf).unwrap();
    for moving in [false, true] {
        world.begin_undo().unwrap();
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                if moving {
                    world.move_to(&mut destination, &[root]).unwrap();
                } else {
                    world.despawn_shared(&Shared(3u8));
                }
            }))
            .is_err()
        );
        assert_eq!(world.end_undo().unwrap(), 0);
        assert_eq!(world.len(), 4);
        assert_eq!(destination.len(), 0);
        assert_eq!(world.target::<ChildOf>(child), Some(root));
        assert_eq!(world.target::<ChildOf>(leaf), Some(child));
        assert_eq!(world.target::<Refers>(neighbor), Some(leaf));
    }
    switch.store(false, Ordering::Relaxed);
    world.begin_undo().unwrap();
    world.move_to(&mut destination, &[root]).unwrap();
    assert_eq!(world.end_undo().unwrap(), 4);
    assert_eq!(world.len(), 1);
    assert_eq!(world.target::<Refers>(neighbor), None);
}

#[test]
fn replacing_partners_prepares_both_displaced_owners() {
    enum Pair {}
    impl crate::Relation for Pair {
        const SYMMETRIC: bool = true;
        const EXCLUSIVE: bool = true;
    }
    let mut world = World::new();
    let switches = std::array::from_fn::<_, 4, _>(|_| Arc::new(AtomicBool::new(false)));
    let [a, b, c, d] = switches
        .each_ref()
        .map(|s| world.spawn((Sample(s.clone()),)).unwrap());
    world.relate::<Pair>(a, b).unwrap();
    world.relate::<Pair>(c, d).unwrap();
    world.begin_undo().unwrap();
    for fail in &switches {
        fail.store(true, Ordering::Relaxed);
        assert!(catch_unwind(AssertUnwindSafe(|| world.relate::<Pair>(a, c))).is_err());
        fail.store(false, Ordering::Relaxed);
        for (source, target) in [(a, b), (b, a), (c, d), (d, c)] {
            assert_eq!(world.target::<Pair>(source), Some(target));
            assert_eq!(
                world.related_to::<Pair>(target).iter().collect::<Vec<_>>(),
                [source]
            );
        }
    }
    assert_eq!(world.end_undo().unwrap(), 0);
    world.begin_undo().unwrap();
    world.relate::<Pair>(a, c).unwrap();
    assert_eq!(world.end_undo().unwrap(), 4);
    assert!(world.undo().unwrap());
    assert_eq!(world.target::<Pair>(d), Some(c));
    world.begin_undo().unwrap();
    switches[1].store(true, Ordering::Relaxed);
    assert!(catch_unwind(AssertUnwindSafe(|| world.unrelate::<Pair>(a, b))).is_err());
    switches[1].store(false, Ordering::Relaxed);
    assert_eq!(world.target::<Pair>(b), Some(a));
    assert_eq!(world.end_undo().unwrap(), 0);
    assert!(world.redo().unwrap());
    assert!(world.unrelate::<Pair>(a, c).unwrap());
}

#[test]
fn import_prepares_resident_reciprocal_owners_before_adding_rows() {
    use crate::{LoadOptions, Relation};
    #[derive(Clone)]
    struct Arriving;
    impl Component for Arriving {}
    enum Friends {}
    impl Relation for Friends {
        const SYMMETRIC: bool = true;
    }
    let mut author = World::new();
    author.persist_relation::<Friends>().unwrap();
    let resident = author.spawn_empty();
    let other = author.spawn_empty();
    author.relate::<Friends>(other, resident).unwrap();
    let incoming = author.save_scene(&[other]).unwrap();
    author.unrelate::<Friends>(other, resident).unwrap();
    let original = author.save_scene(&[resident]).unwrap();
    for merge in [false, true] {
        let mut world = World::new();
        world.persist_relation::<Friends>().unwrap();
        let owner = world.load(&original).unwrap()[0];
        let switch = Arc::new(AtomicBool::new(true));
        world.insert(owner, Sample(switch.clone())).unwrap();
        let import = |world: &mut World| {
            if merge {
                let mut worker = World::new();
                worker.persist_relation::<Friends>().unwrap();
                let rows = worker
                    .load_with(
                        &incoming,
                        LoadOptions {
                            keep_external: true,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                worker.insert(rows[0], Arriving).unwrap();
                world.merge(worker).unwrap()[0]
            } else {
                world.load(&incoming).unwrap()[0]
            }
        };
        let before = world.counters();
        world.begin_undo().unwrap();
        assert!(catch_unwind(AssertUnwindSafe(|| import(&mut world))).is_err());
        switch.store(false, Ordering::Relaxed);
        assert_eq!(world.len(), 1);
        assert_eq!(world.counters(), before);
        assert!(world.registry().find::<Arriving>().is_none());
        assert_eq!(world.end_undo().unwrap(), 0);
        assert!(world.related_to::<Friends>(owner).is_empty());
        world.begin_undo().unwrap();
        let new = import(&mut world);
        assert_eq!(world.end_undo().unwrap(), 2);
        assert_eq!(world.target::<Friends>(owner), Some(new));
        assert!(world.undo().unwrap());
        assert!(world.related_to::<Friends>(owner).is_empty());
        assert_eq!(world.len(), 1);
    }
}

#[test]
fn interrupted_capture_keeps_prior_touches_and_redo() {
    let mut world = World::new();
    let switches = std::array::from_fn::<_, 4, _>(|_| Arc::new(AtomicBool::new(false)));
    let owners = switches
        .each_ref()
        .map(|s| world.spawn((Sample(s.clone()),)).unwrap());
    world.begin_undo().unwrap();
    let saved = world.spawn_empty();
    assert_eq!(world.end_undo().unwrap(), 1);
    assert!(world.undo().unwrap());
    for switch in &switches {
        switch.store(true, Ordering::Relaxed);
        world.begin_undo().unwrap();
        assert!(catch_unwind(AssertUnwindSafe(|| world.touch_many(owners))).is_err());
        assert_eq!(world.end_undo().unwrap(), 0);
        switch.store(false, Ordering::Relaxed);
    }
    assert!(world.redo().unwrap());
    assert!(world.contains(saved));
    world.begin_undo().unwrap();
    world.touch(owners[0]);
    switches[0].store(true, Ordering::Relaxed);
    world.touch_many(owners.into_iter().chain(owners));
    assert_eq!(world.end_undo().unwrap(), 4);
}
