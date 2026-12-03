//! Public world identity, descriptor, resource and clock contracts.

use std::alloc::Layout;
use std::any::{TypeId, type_name};
use std::collections::HashSet;
use std::sync::Arc;
use std::thread;
use tessera_ecs::{
    ChangeTick, Component, Partition, RegistryError, Reservation, Shared, Uid, World,
};

#[test]
fn stale_and_foreign_handles_are_rejected() {
    let mut first = World::new();
    let mut second = World::new();
    let entity = first.spawn_empty();
    let other = second.spawn_empty();
    let uid = first.uid(entity).unwrap();
    assert_ne!(second.uid(other), Some(uid));
    assert_eq!(second.resolve(uid), None);
    assert!(!first.despawn(other));
    assert!(!second.contains(entity));
    assert!(first.despawn(entity));
    assert!(first.is_empty());
    let replacement = first.spawn_empty();
    assert_ne!(replacement, entity);
    assert!(!first.despawn(entity));
    assert_eq!(first.resolve(uid), None);
    assert_eq!(first.uid(entity), None);
    assert!(first.contains(replacement));
}

#[test]
fn reservations_activate_out_of_order_and_cancel_cleanly() {
    let mut world = World::new();
    let early = world.reserve();
    let canceled = early.entity();
    let late = world.reserve();
    let live = world.materialize(late).unwrap();
    assert!(!world.contains(canceled));
    assert_eq!(world.len(), 1);
    drop(early);
    let ticket = world.reserve();
    assert_ne!(ticket.entity(), canceled);
    let mut foreign = World::new();
    let ticket = foreign.materialize(ticket).unwrap_err();
    assert!(foreign.is_empty());
    let next = world.materialize(ticket).unwrap();
    assert_eq!(world.resolve(world.uid(next).unwrap()), Some(next));
    assert!(world.contains(live));
    assert!(!world.contains(canceled));
    assert_eq!(world.len(), 2);
    let orphan = world.reserve();
    drop(world);
    drop(orphan);
}

#[test]
fn workers_reserve_distinct_entities() {
    fn shared<T: Send + Sync>() {}

    fn movable<T: Send>() {}

    shared::<World>();
    movable::<Reservation>();
    let mut world = World::new();
    let tickets: Vec<_> = thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| (0..16).map(|_| world.reserve()).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    });
    let entities: HashSet<_> = tickets.iter().map(Reservation::entity).collect();
    assert_eq!(entities.len(), 64);
    assert!(world.is_empty());
    for ticket in tickets.into_iter().rev() {
        assert!(entities.contains(&world.materialize(ticket).unwrap()));
    }
    assert_eq!(world.len(), entities.len());
}

#[test]
fn registry_separates_runtime_and_typed_identity() {
    let mut world = World::new();
    let mut other = World::new();
    let name = type_name::<Vec<u16>>();
    let layout = Layout::new::<Vec<u16>>();
    let typed = world.register::<Vec<u16>>();
    assert_eq!(world.registry().find::<Vec<u16>>(), Some(typed));
    assert_eq!(typed, world.register::<Vec<u16>>());
    let info = world.registry().get(typed).unwrap();
    assert_eq!(info.name(), name);
    assert_eq!(info.layout(), layout);
    assert_eq!(info.rust_type(), Some(TypeId::of::<Vec<u16>>()));
    let dynamic = world.register_dynamic(name, layout).unwrap();
    assert_ne!(typed, dynamic);
    assert_eq!(world.registry().get(dynamic).unwrap().rust_type(), None);
    assert_eq!(
        world.register_dynamic(name, Layout::new::<()>()),
        Err(RegistryError::LayoutConflict(name.into()))
    );
    assert_eq!(world.register_dynamic(name, layout), Ok(dynamic));
    assert_eq!(
        world.register_dynamic("  ", layout),
        Err(RegistryError::EmptyName)
    );
    let foreign = other.register::<Vec<u16>>();
    assert!(world.registry().get(foreign).is_none());
    assert!(other.registry().get(typed).is_none());
}

#[test]
fn typed_lookup_rekeys_colliding_and_overflow_descriptors_on_snapshot() {
    #[derive(Clone)]
    struct Payload<const N: u8>(u8);

    impl<const N: u8> Component for Payload<N> {}

    fn verify<const N: u8>(source: &World, snapshot: &World, uid: Uid) {
        let id = source.registry().find::<Payload<N>>().unwrap();
        let copy = snapshot.registry().find::<Payload<N>>().unwrap();
        assert_ne!(id, copy);
        assert_eq!(
            snapshot.registry().get(copy).unwrap().rust_type(),
            Some(TypeId::of::<Payload<N>>())
        );
        for world in [source, snapshot] {
            let entity = world.resolve(uid).unwrap();
            assert_eq!(world.get::<Payload<N>>(entity).unwrap().0, N);
        }
    }

    let mut world = World::new();

    macro_rules! exercise {
        ($($size:literal),+) => {{
            let uids = [$({
                let e = world.spawn((Payload::<$size>($size),)).unwrap();
                world.uid(e).unwrap()
            }),+];
            let snapshot = world.clone_world().unwrap();
            let mut uids = uids.into_iter();
            $(verify::<$size>(&world, &snapshot, uids.next().unwrap());)+
            assert!(snapshot.registry().find::<String>().is_none());
        }};
    }

    // More types than direct slots guarantees collisions and overflow on every compiler build.
    exercise!(
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31, 32
    );
}

#[test]
fn resources_transfer_ownership() {
    let mut world = World::new();
    let value = Arc::new(42);
    let weak = Arc::downgrade(&value);
    assert!(world.insert_resource(value).is_none());
    assert!(world.resource::<i32>().is_none());
    let original = world.insert_resource(Arc::new(7_i32)).unwrap();
    assert_eq!(*original, 42);
    drop(original);
    assert!(weak.upgrade().is_none());
    *Arc::make_mut(world.resource_mut::<Arc<i32>>().unwrap()) += 1;
    assert_eq!(*world.remove_resource::<Arc<i32>>().unwrap(), 8);
    assert!(world.remove_resource::<Arc<i32>>().is_none());
}

#[test]
fn ticks_order_wraparound_and_saturate_at_the_sweep() {
    let before = ChangeTick::from_raw(u32::MAX - 2);
    let recent = ChangeTick::from_raw(u32::MAX);
    let now = ChangeTick::from_raw(1);
    assert!(recent.is_newer_than(before, now));
    assert!(!before.is_newer_than(recent, now));
    assert!(!recent.is_newer_than(recent, now));
    assert!(now.is_newer_than(recent, now));
    let mut ancient = ChangeTick::from_raw(now.raw().wrapping_sub(ChangeTick::MAX_AGE + 17));
    ancient.clamp(now);
    assert_eq!(ancient.raw(), now.raw().wrapping_sub(ChangeTick::MAX_AGE));
    let mut still_recent = recent;
    still_recent.clamp(now);
    assert_eq!(still_recent, recent);
    assert!(ChangeTick::from_raw(ChangeTick::SWEEP_INTERVAL).sweep_due());
    assert!(ChangeTick::from_raw(0).sweep_due());
    assert!(!before.sweep_due());
    let mut world = World::new();
    assert_eq!(world.advance_change_tick(), now);
    assert_eq!(world.change_tick(), now);
}

#[test]
fn stats_count_live_cells_and_shared_keys_across_physical_tables() {
    #[derive(Clone, Component)]
    struct Position(i32);

    #[derive(Clone, Component)]
    struct Speed(i32);

    #[derive(Clone, Component)]
    #[component(storage = "sparse")]
    struct Notes {
        label: String,
    }

    #[derive(Clone, Component)]
    #[component(storage = "toggle")]
    struct Marked;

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
    // One membership bit word covers the owner's slot.
    assert_eq!((tag.rows, tag.tables, tag.bytes), (1, 1, size_of::<u64>()));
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
    let values = (
        w.get::<Position>(c).unwrap().0,
        w.get::<Speed>(b).unwrap().0,
        w.get::<Notes>(b).unwrap().label.as_str(),
    );
    assert_eq!(values, (3, 3, "heap"));
}
