//! Exercise terminal allocator states directly without issuing billions of IDs.

use super::*;

#[test]
fn exhausted_pool_can_still_recycle_and_final_generation_retires() {
    let world = WorldId::new();
    let mut pool = Allocator::new(Pool {
        next: u64::from(u32::MAX),
        free: Vec::new(),
    });
    let ticket = pool.reserve(world);
    assert_eq!(ticket.entity().index, u32::MAX);
    assert!(std::panic::catch_unwind(|| pool.reserve(world)).is_err());
    drop(ticket);
    let state = pool.exclusive();
    let reused = state.take(world).unwrap();
    assert_eq!(reused.index, u32::MAX);
    assert_eq!(reused.generation, 1);
    state.recycle(Entity {
        generation: u32::MAX,
        ..reused
    });
    assert!(state.take(world).is_none());
}

#[test]
fn a_batch_takes_free_slots_first_and_refuses_what_the_slots_cannot_cover() {
    let world = WorldId::new();
    let freed = Entity {
        world,
        index: 3,
        generation: 2,
    };
    let mut pool = Pool {
        next: u64::from(u32::MAX) - 1,
        free: vec![freed],
    };
    // One free slot and two fresh indices remain; four handles cannot be issued.
    assert!(pool.take_many(world, 4).is_none());
    assert_eq!((pool.next, pool.free.len()), (u64::from(u32::MAX) - 1, 1));
    let issued = pool.take_many(world, 3).unwrap();
    let indices: Vec<_> = issued.iter().map(|e| (e.index, e.generation)).collect();
    assert_eq!(indices, [(3, 2), (u32::MAX - 1, 0), (u32::MAX, 0)]);
    assert!(pool.take(world).is_none());
}

/// Recyclable `(index, generation)` pairs, sorted.
fn free(allocator: &mut Allocator) -> Vec<(u32, u32)> {
    let mut slots: Vec<_> = allocator
        .exclusive()
        .free
        .iter()
        .map(|e| (e.index, e.generation))
        .collect();
    slots.sort_unstable();
    slots
}

#[test]
fn a_dropped_batch_cancels_only_its_uncommitted_handles() {
    let world = WorldId::new();
    let mut allocator = Allocator::default();
    let mut batch = allocator.reserve_many(world, 3);
    let issued = batch.entities().to_vec();
    batch.commit();
    drop(batch);
    assert_eq!(
        free(&mut allocator),
        [(issued[1].index, 1), (issued[2].index, 1)]
    );
}

#[test]
fn an_appended_run_owns_exactly_the_uncommitted_handles() {
    let world = WorldId::new();
    let mut allocator = Allocator::default();
    let mut first = allocator.reserve_many(world, 2);
    let mut second = allocator.reserve_many(world, 2);
    let issued = [first.entities(), second.entities()].concat();
    second.commit();
    first.append(second);
    assert_eq!(first.entities(), [issued[0], issued[1], issued[3]]);
    first.commit();
    drop(first);
    assert_eq!(
        free(&mut allocator),
        [(issued[1].index, 1), (issued[3].index, 1)]
    );
}
