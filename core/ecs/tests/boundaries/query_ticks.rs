//! Query clocks at wrap boundaries and after a complete unattended wrap.

use super::execution::PARALLEL_ROWS;
use super::*;
use crate::{Commands, Query, Schedule, Storage};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

#[derive(Clone)]
struct Number(u32);

impl Component for Number {}

#[test]
fn dormant_and_recent_queries_span_tick_wrap() {
    let mut world = World::new();
    world.change_tick = ChangeTick::from_raw(u32::MAX - 1);
    let e = world.spawn((Number(0),)).unwrap();
    let mut query = QueryState::<Entity, Changed<Number>>::new(&mut world).unwrap();
    let mut seen = Vec::new();
    query.each(&mut world, |e| seen.push(e)).unwrap();
    assert_eq!(seen, [e]);
    world.advance_change_tick();
    world.get_mut::<Number>(e).unwrap().0 = 1;
    world.advance_change_tick();
    seen.clear();
    query.each(&mut world, |e| seen.push(e)).unwrap();
    assert_eq!(seen, [e]);
    // Advance one complete clock period, then publish a write at the same low tick.
    world.elapsed_change_ticks += 1u64 << 32;
    world.get_mut::<Number>(e).unwrap().0 = 2;
    seen.clear();
    query.each(&mut world, |e| seen.push(e)).unwrap();
    assert_eq!(seen, [e]);
}

#[test]
fn scheduled_observation_advances_across_wrap_before_command_publication() {
    let mut world = World::new();
    world.change_tick = ChangeTick::from_raw(u32::MAX - 1);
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
    let half = PARALLEL_ROWS / 2;
    let mut world = World::new();
    let entities = world
        .spawn_batch((0..PARALLEL_ROWS as u32).map(|i| (Number(i),)))
        .unwrap();
    let now = world.advance_change_tick();
    let workers = Mutex::new(Vec::new());
    QueryState::<&mut Number>::new(&mut world)
        .unwrap()
        .par_each_with_workers(&mut world, 2, |mut n| {
            if (n.0 as usize).is_multiple_of(half) {
                workers.lock().unwrap().push(thread::current().id());
                n.0 += 1;
            }
        })
        .unwrap();
    let workers = workers.into_inner().unwrap();
    assert_eq!(workers.len(), 2);
    assert_ne!(workers[0], workers[1]);
    for (i, &entity) in entities.iter().enumerate() {
        let written = i.is_multiple_of(half);
        assert_eq!(
            world.get::<Number>(entity).unwrap().0,
            i as u32 + u32::from(written)
        );
        assert_eq!(world.changed_tick::<Number>(entity) == Some(now), written);
    }
}

#[test]
fn sparse_worker_leases_survive_the_table_scan_cutoff() {
    #[derive(Clone)]
    struct Score(u32);

    impl Component for Score {
        const STORAGE: Storage = Storage::Sparse;
    }

    let half = PARALLEL_ROWS / 2;
    // Row of fill slot 32, a member of every fill below, in the second worker's half.
    let second = 32 * 37 % PARALLEL_ROWS;
    assert!(second >= half);
    let mut world = World::new();
    let entities = world
        .spawn_batch((0..PARALLEL_ROWS as u32).map(|i| (Number(i),)))
        .unwrap();
    // Two rows in another table preserve the half-world cutoff while one owns a sparse value.
    let outside = world.spawn((Score(u32::MAX),)).unwrap();
    world.spawn_empty();
    let original = world.change_tick();
    let mut query = QueryState::<(&Number, &mut Score)>::new(&mut world).unwrap();
    let mut oracle = vec![None; entities.len()];
    let mut filled = 0;
    for members in [half - 1, half, half + 1, PARALLEL_ROWS] {
        for slot in filled..members {
            let row = slot * 37 % entities.len();
            world.insert(entities[row], Score(row as u32)).unwrap();
            oracle[row] = Some((row as u32, world.change_tick()));
        }
        filled = members;
        let now = world.advance_change_tick();
        let workers = Mutex::new(Vec::new());
        let visited = AtomicUsize::new(0);
        query
            .par_each_with_workers(&mut world, 2, |(number, mut value)| {
                visited.fetch_add(1, Ordering::Relaxed);
                // A known member in each worker half, independent of callback order.
                if number.0 == 0 || number.0 as usize == second {
                    workers.lock().unwrap().push(thread::current().id());
                }
                if number.0 % 5 != 0 {
                    value.0 += 1;
                }
            })
            .unwrap();
        let workers = workers.into_inner().unwrap();
        assert_eq!(workers.len(), 2);
        assert_ne!(workers[0], workers[1]);
        assert_eq!(visited.into_inner(), members);
        assert_eq!(world.get::<Score>(outside).unwrap().0, u32::MAX);
        assert_eq!(world.changed_tick::<Score>(outside), Some(original));
        for (i, &e) in entities.iter().enumerate() {
            if let Some((v, stamp)) = &mut oracle[i]
                && i % 5 != 0
            {
                *v += 1;
                *stamp = now;
            }
            assert_eq!(world.get::<Score>(e).map(|v| v.0), oracle[i].map(|v| v.0));
            assert_eq!(world.changed_tick::<Score>(e), oracle[i].map(|v| v.1));
        }
    }
}
