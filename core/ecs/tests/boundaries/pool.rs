//! Exercise terminal allocator states directly without issuing billions of IDs.

use super::*;

#[test]
fn exhausted_pool_can_still_recycle_and_final_generation_retires() {
    let world = WorldId::new();
    let pool = Arc::new(Mutex::new(Pool {
        next: u64::from(u32::MAX),
        free: Vec::new(),
    }));
    let ticket = Reservation::new(&pool, world);
    assert_eq!(ticket.entity().index, u32::MAX);
    assert!(std::panic::catch_unwind(|| Reservation::new(&pool, world)).is_err());
    drop(ticket);
    let mut state = pool.lock().unwrap();
    let reused = state.take(world).unwrap();
    assert_eq!(reused.index, u32::MAX);
    assert_eq!(reused.generation, 1);
    state.recycle(Entity {
        generation: u32::MAX,
        ..reused
    });
    assert!(state.take(world).is_none());
}
