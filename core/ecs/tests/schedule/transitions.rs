//! Recovery of started state transitions through the public machine and world.
use std::panic::{AssertUnwindSafe, catch_unwind};
use tessera_ecs::{Res, ScheduleError, State, StateMachine, World, in_state};

#[test]
fn retry_entry_only_after_repairing_a_missing_resource() {
    let mut world = World::new();
    let mut machine = StateMachine::default();
    world.insert_resource(State(1));
    world.insert_resource(0u32);
    machine
        .on_exit(1)
        .add_exclusive("exit", |w| *w.resource_mut::<u32>().unwrap() += 1)
        .unwrap();
    machine
        .on_enter(2)
        .add(&mut world, "requires text", |_: Res<'_, String>| {})
        .unwrap();
    assert!(matches!(
        machine.transition(&mut world, 2),
        Err(ScheduleError::MissingResource(_))
    ));
    assert_eq!(machine.pending(&world), Some(&2));
    assert!(!in_state(2)(&world));
    assert_eq!(
        machine.transition(&mut world, 2),
        Err(ScheduleError::PendingEntry)
    );
    assert_eq!(
        StateMachine::<i32>::default().retry(&mut world),
        Err(ScheduleError::PendingEntry)
    );
    world.insert_resource(String::new());
    assert!(machine.retry(&mut world).unwrap());
    assert!(in_state(2)(&world));
    assert_eq!(world.resource::<u32>(), Some(&1));
    assert!(!machine.transition(&mut world, 2).unwrap());
}

#[test]
fn interrupted_exit_and_initial_entry_can_be_aborted_after_reconciliation() {
    let mut world = World::new();
    let mut machine = StateMachine::default();
    machine
        .on_enter(1)
        .add_exclusive("interrupted", |w| {
            assert!(in_state(1)(w));
            assert_eq!(
                StateMachine::<i32>::default().abort(w),
                Err(ScheduleError::PendingEntry)
            );
            panic!("application cancelled entry");
        })
        .unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| machine.transition(&mut world, 1))).is_err());
    assert!(StateMachine::<i32>::default().abort(&mut world).unwrap());
    assert!(world.resource::<State<i32>>().is_none());
    world.insert_resource(State(3));
    machine
        .on_exit(3)
        .add(&mut world, "requires text", |_: Res<'_, String>| {})
        .unwrap();
    assert!(machine.transition(&mut world, 2).is_err());
    assert_eq!(
        machine.transition(&mut world, 4),
        Err(ScheduleError::PendingExit)
    );
    assert!(machine.abort(&mut world).unwrap());
    assert!(in_state(3)(&world));
}
#[test]
fn replacement_world_does_not_inherit_the_original_transition() {
    use std::sync::{Arc, Mutex};
    let saved = Arc::new(Mutex::new(None));
    let slot = saved.clone();
    let mut machine = StateMachine::default();
    machine
        .on_enter(4)
        .add_exclusive("replace", move |w| {
            *slot.lock().unwrap() = Some(std::mem::take(w));
        })
        .unwrap();
    let mut world = World::new();
    assert_eq!(
        machine.transition(&mut world, 4),
        Err(ScheduleError::ForeignWorld)
    );
    assert!(machine.pending(&world).is_none());
    let mut original = saved.lock().unwrap().take().unwrap();
    assert_eq!(machine.pending(&original), Some(&4));
    assert!(machine.abort(&mut original).unwrap());
}
