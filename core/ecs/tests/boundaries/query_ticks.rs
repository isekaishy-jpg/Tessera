//! Query clocks at wrap boundaries and after a complete unattended wrap.

use super::*;

#[derive(Clone)]
struct Number(u32);
impl Component for Number {}

#[test]
fn dormant_and_recent_queries_span_tick_wrap() {
    let mut world = World::new();
    world.tick = Tick::from_raw(u32::MAX - 1);
    let e = world.spawn((Number(0),)).unwrap();
    let mut query = QueryState::<Entity, Changed<Number>>::new(&mut world).unwrap();
    let mut seen = Vec::new();
    query.each(&mut world, |e| seen.push(e)).unwrap();
    assert_eq!(seen, [e]);
    world.advance_tick();
    world.get_mut::<Number>(e).unwrap().0 = 1;
    world.advance_tick();
    seen.clear();
    query.each(&mut world, |e| seen.push(e)).unwrap();
    assert_eq!(seen, [e]);
    // Advance one complete clock period, then publish a write at the same low tick.
    world.elapsed_ticks += 1u64 << 32;
    world.get_mut::<Number>(e).unwrap().0 = 2;
    seen.clear();
    query.each(&mut world, |e| seen.push(e)).unwrap();
    assert_eq!(seen, [e]);
}

#[test]
fn scheduled_observation_advances_across_wrap_before_command_publication() {
    use crate::{Commands, Query, Schedule};

    let mut world = World::new();
    world.tick = Tick::from_raw(u32::MAX - 1);
    let entity = world.spawn((Number(1),)).unwrap();
    world.insert_resource(Vec::<u32>::new());
    let mut schedule = Schedule::new();
    schedule
        .add(
            &mut world,
            "sample",
            move |mut query: Query<'_, &Number, Changed<Number>>, cmd: &mut Commands<'_>| {
                let observed = query.get(entity).map(|v| v.0);
                cmd.queue(move |world| {
                    if let Some(value) = observed {
                        world.resource_mut::<Vec<u32>>().unwrap().push(value);
                    }
                    if observed == Some(1) {
                        world.get_mut::<Number>(entity).unwrap().0 = 2;
                    }
                });
            },
        )
        .unwrap();
    for _ in 0..3 {
        schedule.run_sequential(&mut world).unwrap();
    }
    assert_eq!(world.resource::<Vec<u32>>().unwrap(), &[1, 2]);
}

#[test]
fn two_workers_mutate_and_stamp_disjoint_table_halves() {
    use std::sync::Mutex;
    use std::thread;

    let mut world = World::new();
    let entities = world.spawn_batch((0..2048).map(|i| (Number(i),))).unwrap();
    let now = world.advance_tick();
    let workers = Mutex::new(Vec::new());
    QueryState::<&mut Number>::new(&mut world)
        .unwrap()
        .par_each_with_workers(&mut world, 2, |mut n| {
            if n.0 % 1024 == 0 {
                workers.lock().unwrap().push(thread::current().id());
                n.0 += 1;
            }
        })
        .unwrap();
    let workers = workers.into_inner().unwrap();
    assert_eq!(workers.len(), 2);
    assert_ne!(workers[0], workers[1]);
    for (i, &entity) in entities.iter().enumerate() {
        let written = i % 1024 == 0;
        assert_eq!(
            world.get::<Number>(entity).unwrap().0,
            i as u32 + u32::from(written)
        );
        assert_eq!(world.changed_tick::<Number>(entity) == Some(now), written);
    }
}
