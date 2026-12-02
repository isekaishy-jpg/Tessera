//! Scheduling, publication and frame behavior through the game-facing API.

#[path = "schedule/observation.rs"]
mod observation;

#[path = "schedule/transitions.rs"]
mod transitions;

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tessera_ecs::*;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Value(i32);
impl Component for Value {}

#[test]
fn commands_events_and_removals_have_distinct_publication_boundaries() {
    type Seen = (Vec<i32>, Vec<Entity>, Vec<Entity>);
    let mut world = World::new();
    world.insert_resource(Seen::default());
    let mut schedule = Schedule::new();
    schedule
        .add(
            &mut world,
            "create",
            |commands: &mut Commands<'_>,
             mut once: Local<'_, bool>,
             mut events: EventWriter<'_, i32>| {
                if !*once {
                    let e = commands.spawn((Value(1),));
                    commands.queue(move |world| assert_eq!(world.get::<Value>(e), Some(&Value(1))));
                    commands.insert(e, Value(2));
                    commands.queue(move |world| assert_eq!(world.get::<Value>(e), Some(&Value(2))));
                    commands.remove::<Value>(e);
                    events.send(71);
                    *once = true;
                }
            },
        )
        .unwrap();
    schedule
        .add(
            &mut world,
            "first",
            |events: EventReader<'_, i32>,
             removed: RemovedComponents<'_, Value>,
             mut log: ResMut<'_, Seen>| {
                log.0.extend(events.iter().copied());
                log.1.extend(removed.iter().copied());
            },
        )
        .unwrap();
    schedule
        .add(
            &mut world,
            "second",
            |removed: RemovedComponents<'_, Value>, mut log: ResMut<'_, Seen>| {
                log.2.extend(removed.iter().copied());
            },
        )
        .unwrap();
    schedule.after("first", "create").unwrap();
    schedule.after("second", "first").unwrap();
    schedule.run(&mut world).unwrap();
    let seen = world.resource::<Seen>().unwrap();
    assert!(seen.0.is_empty());
    assert_eq!(seen.1.len(), 1);
    assert_eq!(seen.1, seen.2);
    schedule.run(&mut world).unwrap();
    assert_eq!(world.resource::<Seen>().unwrap().0, [71]);
    assert_eq!(world.resource::<Seen>().unwrap().1.len(), 1);
}

#[test]
fn flags_empty_sets_cycles_and_state_schedules() {
    let mut w = World::new();
    w.insert_resource(Vec::<u32>::new());
    let mut s = Schedule::with_phases();
    s.add_exclusive("paint", |w| w.resource_mut::<Vec<u32>>().unwrap().push(3))
        .unwrap();
    s.add_exclusive("read", |w| w.resource_mut::<Vec<u32>>().unwrap().push(1))
        .unwrap();
    s.in_set("read", "first").unwrap();
    s.in_set("paint", "extract").unwrap();
    s.unless("extract", RunFlags::HEADLESS).unwrap();
    s.run(&mut w).unwrap();
    assert_eq!(w.resource::<Vec<u32>>().unwrap(), &[1, 3]);
    w.insert_resource(RunFlags::HEADLESS | RunFlags::SERVER);
    s.run(&mut w).unwrap();
    assert_eq!(w.resource::<Vec<u32>>().unwrap(), &[1, 3, 1]);
    s.before("paint", "read").unwrap();
    let tick = w.tick();
    let Err(ScheduleError::Cycle(names)) = s.run(&mut w) else {
        panic!("cycle expected")
    };
    assert!(names.iter().any(|n| n == "paint") && names.iter().any(|n| n == "read"));
    assert_eq!(tick, w.tick());

    let mut machine = StateMachine::<u32>::default();
    machine
        .on_exit(1)
        .add_exclusive("leaving", |w| assert!(in_state(1u32)(w)))
        .unwrap();
    machine
        .on_enter(2)
        .add_exclusive("entered", |w| assert!(in_state(2u32)(w)))
        .unwrap();
    assert!(machine.transition(&mut w, 1).unwrap());
    assert!(machine.transition(&mut w, 2).unwrap());
    assert!(!machine.transition(&mut w, 2).unwrap());
    assert_eq!(tick, w.tick());
    let mut clock = FixedStep::new(Duration::from_millis(10), 3).unwrap();
    assert_eq!(
        clock.advance(Duration::from_millis(45)),
        StepCount {
            steps: 3,
            alpha: 0.5
        }
    );
    assert_eq!(
        clock.advance(Duration::from_millis(5)),
        StepCount {
            steps: 1,
            alpha: 0.0
        }
    );
}

#[test]
fn physical_resource_loans_allow_parallel_work_and_reject_aliases() {
    let mut w = World::new();
    w.insert_resource(2u32);
    w.insert_resource(3u64);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut s = Schedule::new();
    assert!(matches!(
        s.add(&mut w, "bad", |_: Res<'_, u32>, _: ResMut<'_, u32>| {}),
        Err(ScheduleError::Conflict(_))
    ));
    assert!(matches!(
        s.add(&mut w, "bad", |_: WorldRef<'_>, _: ResMut<'_, u32>| {}),
        Err(ScheduleError::Conflict(_))
    ));
    s.set_workers(std::num::NonZeroUsize::new(2).unwrap());
    let first = seen.clone();
    s.add(
        &mut w,
        "left",
        move |mut v: ResMut<'_, u32>, scratch: FrameAlloc<'_>| {
            *v += scratch.copy_slice(&[2u32])[0];
            first.lock().unwrap().push(std::thread::current().id());
        },
    )
    .unwrap();
    let second = seen.clone();
    s.add(&mut w, "right", move |mut v: ResMut<'_, u64>| {
        *v += 3;
        second.lock().unwrap().push(std::thread::current().id());
    })
    .unwrap();
    s.set_work("left", 100_000).unwrap();
    s.set_work("right", 100_000).unwrap();
    s.set_profiling(true);
    s.run(&mut w).unwrap();
    let threads = seen.lock().unwrap();
    assert_eq!(threads.len(), 2);
    assert_ne!(threads[0], threads[1]);
    assert_eq!(w.resource::<u32>(), Some(&4));
    assert_eq!(w.resource::<u64>(), Some(&6));
    assert!(s.timings().iter().all(|t| t.runs == 1));
}

#[test]
fn signals_rotate_deduplicate_and_drop_stale_entities() {
    let mut world = World::new();
    let entities = world.spawn_batch((0..3).map(|i| (Value(i),))).unwrap();
    world.despawn(entities[1]);
    world.insert_resource(Signals::default());
    let signals = world.resource::<Signals>().unwrap();
    std::thread::scope(|s| {
        for &e in &entities {
            s.spawn(move || {
                signals.raise::<Value>(e);
                signals.raise::<Value>(e);
            });
        }
    });
    let mut schedule = Schedule::new();
    schedule.run(&mut world).unwrap();
    assert_eq!(
        world.resource::<Signals>().unwrap().received::<Value>(),
        &[entities[0], entities[2]]
    );
    schedule.run(&mut world).unwrap();
    assert!(
        world
            .resource::<Signals>()
            .unwrap()
            .received::<Value>()
            .is_empty()
    );
}

/// Sparse membership used to split writable dense rows that share a physical table.
#[derive(Clone)]
struct Selected;
impl Component for Selected {
    const STORAGE: Storage = Storage::Sparse;
}

#[test]
fn query_grants_split_actual_rows_and_rebind_after_command_playback() {
    let mut w = World::new();
    let entities = w.spawn_batch((0..12).map(|n| (Value(n),))).unwrap();
    for &e in entities.iter().step_by(2) {
        w.insert(e, Selected).unwrap();
    }
    let e0 = entities[0];
    let e1 = entities[1];
    let mut s = Schedule::new();
    assert!(matches!(
        s.add(
            &mut w,
            "invalid",
            |_: Query<'_, &mut Value>, _: Query<'_, &Value>| {}
        ),
        Err(ScheduleError::Conflict(_))
    ));
    s.add(
        &mut w,
        "paired",
        move |mut even: Query<'_, &mut Value, With<Selected>>,
              mut odd: Query<'_, &mut Value, Without<Selected>>,
              cmds: &mut Commands<'_>| {
            assert!(even.get(e1).is_none() && odd.get(e0).is_none());
            even.each(|mut n| {
                n.0 += 2;
                odd.get(e1).unwrap().0 += 1;
            });
            cmds.remove::<Selected>(e0);
            cmds.queue(|w| w.trim_tables(0));
        },
    )
    .unwrap();
    s.add(
        &mut w,
        "after",
        move |mut q: Query<'_, &Value, Without<Selected>>| {
            assert_eq!(q.get(e0).unwrap().0, 2);
            assert_eq!(q.get(e1).unwrap().0, 7);
        },
    )
    .unwrap();
    s.after("after", "paired").unwrap();
    s.run(&mut w).unwrap();
}

#[test]
fn scheduled_slices_name_their_own_table_and_rows() {
    /// Dense marker that puts rows in a second table.
    #[derive(Clone)]
    struct Mass;
    impl Component for Mass {}
    let mut w = World::new();
    w.spawn_batch((0..4).map(|i| (Value(i),))).unwrap();
    let heavy = w.spawn_batch((0..4).map(|i| (Value(i), Mass))).unwrap();
    for i in [0, 2, 3] {
        w.insert(heavy[i], Selected).unwrap();
    }
    let ids = (w.register::<Value>(), w.register::<Mass>());
    type Origins = Vec<(SliceOrigin, SliceOrigin)>;
    let seen = Arc::new(Mutex::new((Origins::new(), Vec::new())));
    let log = seen.clone();
    let mut s = Schedule::new();
    s.add(
        &mut w,
        "nested",
        move |mut pairs: Query<'_, (&Value, &Mass)>,
              mut singles: Query<'_, &Value, Without<Mass>>,
              mut runs: Query<'_, (&Value, &Mass), With<Selected>>| {
            let mut log = log.lock().unwrap();
            let (tables, filtered) = &mut *log;
            pairs
                .each_slices(|(values, masses)| {
                    assert_eq!((values.component(), masses.component()), ids);
                    assert_eq!(values.origin(), masses.origin());
                    singles
                        .each_slices(|others| tables.push((values.origin(), others.origin())))
                        .unwrap();
                })
                .unwrap();
            runs.each_slices(|(values, masses)| {
                assert_eq!(values.origin(), masses.origin());
                filtered.push((values.origin(), values[0].0, values.len()));
            })
            .unwrap();
        },
    )
    .unwrap();
    s.run(&mut w).unwrap();
    let (tables, filtered) = &*seen.lock().unwrap();
    assert_eq!(tables.len(), 1);
    assert_ne!(tables[0].0, tables[0].1);
    let rows: Vec<_> = filtered.iter().map(|run| (run.1, run.2)).collect();
    assert_eq!(rows, [(0, 1), (2, 2)]);
    assert_ne!(filtered[0].0, filtered[1].0);
    assert!(filtered.iter().all(|run| run.0 != tables[0].0));
}

#[test]
fn scheduled_segments_name_their_own_rows() {
    let mut w = World::new();
    w.spawn_batch((0..70_000).map(|i| (Value(i),))).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut s = Schedule::new();
    // One system selecting more than 65 536 rows is admitted two workers, so its grant is cut
    // into 16 384-row segments.
    s.set_workers(std::num::NonZeroUsize::new(2).unwrap());
    s.add(&mut w, "segments", move |mut q: Query<'_, &Value>| {
        q.each_slices(|values| {
            log.lock()
                .unwrap()
                .push((format!("{:?}", values.origin()), values[0].0, values.len()));
        })
        .unwrap();
    })
    .unwrap();
    s.run(&mut w).unwrap();
    let seen = seen.lock().unwrap();
    let starts = [0, 16_384, 32_768, 49_152, 65_536];
    assert_eq!(seen.len(), starts.len());
    for ((origin, first, len), start) in seen.iter().zip(starts) {
        let end = (start + 16_384).min(70_000);
        assert_eq!((*first as usize, *len), (start, end - start));
        assert!(
            origin.ends_with(&format!("start: {start}, end: {end} }}")),
            "{origin}"
        );
    }
}

#[test]
// Under Miri, boundaries/workers.rs and the standalone_and_scheduled_splits test cover admission.
#[cfg(not(miri))]
fn batches_admit_workers_from_rows_seeded_earlier_in_the_frame() {
    let mut w = World::new();
    let mut s = Schedule::new();
    s.set_workers(std::num::NonZeroUsize::new(4).unwrap());
    s.set_profiling(true);
    // 70 000 rows weigh two 65 536-row workers, under the cap of four.
    s.add_exclusive("seed", |w| {
        w.spawn_batch((0..70_000).map(|i| (Value(i),))).unwrap();
    })
    .unwrap();
    s.add(&mut w, "update", |mut q: Query<'_, &mut Value>| {
        q.par_each(|mut v| v.0 += 1);
    })
    .unwrap();
    s.after("update", "seed").unwrap();
    s.run(&mut w).unwrap();
    let workers: Vec<_> = s
        .timings()
        .iter()
        .map(|t| (t.name.as_str(), t.workers))
        .collect();
    assert_eq!(workers, [("seed", 1), ("update", 2)]);
    let mut sum = 0i64;
    QueryState::<&Value>::new(&mut w)
        .unwrap()
        .each(&mut w, |v| sum += i64::from(v.0))
        .unwrap();
    assert_eq!(sum, 70_000 * 69_999 / 2 + 70_000);
}

#[test]
fn standalone_and_scheduled_splits_share_workers_across_frames_and_caps() {
    // Miri splits fewer rows; the declared work admits two workers to each batch either way.
    let count = if cfg!(miri) { 4096 } else { 70_000 };
    let mut w = World::new();
    let rows = w.spawn_batch((0..count).map(|i| (Value(i),))).unwrap();
    let mut s = Schedule::new();
    s.add(&mut w, "before", |mut q: Query<'_, &mut Value>| {
        q.par_each(|mut v| v.0 += 1);
    })
    .unwrap();
    // A standalone split between two parallel batches runs on the same world pool.
    s.add_exclusive("standalone", |w| {
        QueryState::<&mut Value>::new(w)
            .unwrap()
            .par_each(w, |mut v| v.0 *= 2)
            .unwrap();
    })
    .unwrap();
    s.add(&mut w, "after", |mut q: Query<'_, &mut Value>| {
        q.par_each(|mut v| v.0 -= 3);
    })
    .unwrap();
    s.after("standalone", "before").unwrap();
    s.after("after", "standalone").unwrap();
    s.set_work("before", 100_000).unwrap();
    s.set_work("after", 100_000).unwrap();
    let frame = |v: i32| (v + 1) * 2 - 3;
    let mut expected: Vec<i32> = (0..count).collect();
    for cap in [4, 2, 2] {
        s.set_workers(std::num::NonZeroUsize::new(cap).unwrap());
        s.run(&mut w).unwrap();
        expected.iter_mut().for_each(|v| *v = frame(*v));
        let actual: Vec<i32> = rows.iter().map(|&e| w.get::<Value>(e).unwrap().0).collect();
        assert_eq!(actual, expected, "cap {cap}");
    }
}

#[test]
fn concurrent_filtered_queries_stamp_disjoint_rows_and_share_read_only_worlds() {
    let mut w = World::new();
    let rows = w.spawn_batch((0..16).map(|n| (Value(n),))).unwrap();
    for &e in rows.iter().skip(1).step_by(2) {
        w.insert(e, Selected).unwrap();
    }
    let mut s = Schedule::new();
    s.add(
        &mut w,
        "evens",
        |mut q: Query<'_, (&mut Value, Has<Selected>), Without<Selected>>| {
            q.each(|(mut n, has)| {
                assert!(!has);
                n.0 *= 3;
            });
        },
    )
    .unwrap();
    s.add(
        &mut w,
        "odds",
        |mut q: Query<'_, (&mut Value, &mut Selected)>| {
            q.each(|(mut n, marker)| {
                assert_eq!(size_of_val(&*marker), 0);
                n.0 *= 2;
            });
        },
    )
    .unwrap();
    s.set_workers(std::num::NonZeroUsize::new(2).unwrap());
    s.set_work("evens", 100_000).unwrap();
    s.set_work("odds", 100_000).unwrap();
    let sample = rows[3];
    s.add(
        &mut w,
        "read",
        move |world: WorldRef<'_>, mut q: Query<'_, (&Value, Option<&Selected>)>| {
            let (value, mark) = q.get(sample).unwrap();
            assert!(mark.is_some());
            assert_eq!(value, world.get::<Value>(sample).unwrap());
        },
    )
    .unwrap();
    s.after("read", "evens").unwrap();
    s.after("read", "odds").unwrap();
    s.run(&mut w).unwrap();
    for (i, &e) in rows.iter().enumerate() {
        assert_eq!(
            w.get::<Value>(e).unwrap().0,
            i as i32 * if i % 2 == 0 { 3 } else { 2 }
        );
        assert_eq!(w.changed_tick::<Value>(e), Some(w.tick()));
    }
}

#[derive(Clone)]
struct Active;
impl Component for Active {
    const STORAGE: Storage = Storage::Toggle;
}

#[test]
fn disjoint_toggle_writers_stamp_only_touched_entities_across_a_bitset_boundary() {
    let mut world = World::new();
    let entities = world
        .spawn_batch((0..68).map(|i| (Value(i), Active)))
        .unwrap();
    for &e in entities.iter().step_by(2) {
        world.insert(e, Selected).unwrap();
    }
    let mut schedule = Schedule::new();
    schedule.set_workers(std::num::NonZeroUsize::new(2).unwrap());
    schedule
        .add(
            &mut world,
            "even",
            |mut q: Query<'_, (&Value, &mut Active), With<Selected>>| {
                q.each(|(v, mut tag)| {
                    if v.0 % 4 == 0 {
                        *tag = Active;
                    }
                });
            },
        )
        .unwrap();
    schedule
        .add(
            &mut world,
            "odd",
            |mut q: Query<'_, (&Value, &mut Active), Without<Selected>>| {
                q.each(|(v, mut tag)| {
                    if v.0 % 4 == 1 {
                        *tag = Active;
                    }
                });
            },
        )
        .unwrap();
    schedule.set_work("even", 70_000).unwrap();
    schedule.set_work("odd", 70_000).unwrap();
    let previous = world.tick();
    schedule.run(&mut world).unwrap();
    for (i, e) in entities.into_iter().enumerate() {
        let expected = if i % 4 < 2 { world.tick() } else { previous };
        assert_eq!(world.changed_tick::<Active>(e), Some(expected));
    }
}

#[test]
fn observers_see_completed_rows_and_drain_reentrant_changes_in_fifo_order() {
    let mut w = World::new();
    w.insert_resource(Vec::<u8>::new());
    w.observe::<Value>(On::Add, |w, e| {
        assert!(w.get::<Selected>(e).is_some());
        w.resource_mut::<Vec<u8>>().unwrap().push(1);
        w.insert(e, Value(8)).unwrap();
    });
    w.observe::<Value>(On::Add, |w, _| w.resource_mut::<Vec<u8>>().unwrap().push(2));
    w.observe::<Value>(On::Set, |w, e| {
        w.resource_mut::<Vec<u8>>().unwrap().push(3);
        assert_eq!(w.remove::<Value>(e), Some(Value(8)));
    });
    w.observe::<Value>(On::Remove, |w, e| {
        assert!(w.get::<Value>(e).is_none());
        w.resource_mut::<Vec<u8>>().unwrap().push(4);
    });
    let e = w.spawn((Value(0), Selected)).unwrap();
    assert!(w.contains(e));
    assert_eq!(w.resource::<Vec<u8>>().unwrap(), &[1, 2, 3, 4]);
}

#[test]
fn dynamic_spawner_regroups_after_observer_compaction_and_bulk_removals_are_published() {
    let mut w = World::new();
    w.insert_resource(0usize);
    w.observe::<Value>(On::Add, |w, e| {
        assert_eq!(w.shared::<u8>(e).unwrap().0, 19);
        if w.get::<Value>(e).unwrap().0 == 0 {
            assert!(w.despawn(e));
            w.trim_tables(0);
        }
    });
    w.observe::<Value>(On::Remove, |w, e| {
        assert!(!w.contains(e));
        *w.resource_mut::<usize>().unwrap() += 1;
        w.trim_tables(0);
    });
    let mut spawner = w.dynamic_spawner();
    spawner.group(Shared(19u8));
    let key = spawner.key::<Value>().unwrap();
    for i in 0..4 {
        spawner.write(key, Value(i)).unwrap();
        spawner.spawn();
    }
    drop(spawner);
    assert_eq!(w.despawn_shared(&Shared(19u8)), 3);
    assert_eq!(w.len(), 0);
    assert_eq!(w.resource::<usize>(), Some(&4));
}

#[test]
fn unwinding_discards_pending_observer_notifications_and_command_payloads() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let mut w = World::new();
    w.observe::<Value>(On::Add, |w, e| {
        if w.get::<Value>(e) == Some(&Value(0)) {
            w.insert(e, Value(1)).unwrap();
            panic!("interrupted observer");
        }
    });
    w.insert_resource(0usize);
    w.observe::<Value>(On::Set, |w, _| *w.resource_mut::<usize>().unwrap() += 1);
    assert!(catch_unwind(AssertUnwindSafe(|| w.spawn((Value(0),)))).is_err());
    let e = w.spawn((Value(2),)).unwrap();
    w.insert(e, Value(3)).unwrap();
    assert_eq!(w.resource::<usize>(), Some(&1));

    let mut s = Schedule::new();
    let payload = Arc::new(());
    let source = payload.clone();
    s.add(
        &mut w,
        "command",
        move |cmd: &mut Commands<'_>, mut ran: Local<'_, bool>| {
            if !*ran {
                *ran = true;
                cmd.insert(e, Value(4));
                cmd.queue(|_| panic!("interrupted playback"));
                let owned = source.clone();
                cmd.queue(move |_| drop(owned));
                cmd.despawn(e);
            }
        },
    )
    .unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| s.run(&mut w))).is_err());
    assert_eq!(Arc::strong_count(&payload), 2);
    s.run(&mut w).unwrap();
    assert_eq!(w.get::<Value>(e), Some(&Value(4)));
}

#[test]
fn pinned_function_batches_reborrow_gathered_rows_and_commit_in_dependency_order() {
    let mut w = World::new();
    let entities = w.spawn_batch((0..24).map(|i| (Value(i), Active))).unwrap();
    for &e in entities.iter().step_by(2) {
        w.insert(e, Selected).unwrap();
    }
    let sample = entities[8];
    let skipped = entities[9];
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut s = Schedule::new();
    s.set_workers(std::num::NonZeroUsize::new(2).unwrap());
    s.add(
        &mut w,
        "write",
        move |mut q: Query<'_, (&mut Value, &mut Active), With<Selected>>| {
            assert!(q.get(skipped).is_none());
            q.par_each(|(mut value, mut tag)| {
                value.0 += 2;
                *tag = Active;
            });
            q.get(sample).unwrap().0.0 += 1;
        },
    )
    .unwrap();
    let received = log.clone();
    s.add(
        &mut w,
        "read",
        move |mut q: Query<'_, (&Value, Has<Active>), With<Selected>>| {
            let (v, active) = q.get(sample).unwrap();
            assert!(active);
            received.lock().unwrap().push(v.0);
        },
    )
    .unwrap();
    s.after("read", "write").unwrap();
    let completed = log.clone();
    s.add(&mut w, "done", move || completed.lock().unwrap().push(-1))
        .unwrap();
    s.after("done", "read").unwrap();
    s.run(&mut w).unwrap();
    s.run_sequential(&mut w).unwrap();
    assert_eq!(*log.lock().unwrap(), [11, -1, 14, -1]);
    assert_eq!(w.get::<Value>(skipped), Some(&Value(9)));
}

#[test]
fn dense_row_cache_follows_external_moves_reuse_and_compaction() {
    let mut w = World::new();
    let a = w.spawn((Value(4),)).unwrap();
    let b = w.spawn((Value(7),)).unwrap();
    let sums = Arc::new(Mutex::new(Vec::new()));
    let received = sums.clone();
    let mut s = Schedule::new();
    s.add(&mut w, "sum", move |mut q: Query<'_, &Value>| {
        let mut sum = 0;
        q.each(|v| sum += v.0);
        received.lock().unwrap().push(sum);
    })
    .unwrap();
    s.run(&mut w).unwrap();
    w.insert(a, Disabled).unwrap();
    s.run(&mut w).unwrap();
    w.despawn(b);
    w.remove::<Disabled>(a);
    w.trim_tables(0);
    w.spawn((Value(9),)).unwrap();
    s.run(&mut w).unwrap();
    assert_eq!(*sums.lock().unwrap(), [11, 7, 13]);
}

#[test]
fn set_condition_is_observed_once_per_frame_at_its_first_member() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut w = World::new();
    let mut s = Schedule::new();
    let count = Arc::new(AtomicUsize::new(0));
    let checked = count.clone();
    let ran = Arc::new(AtomicUsize::new(0));
    s.add_set("simulation").unwrap();
    for name in ["first", "second"] {
        let ran = ran.clone();
        s.add(&mut w, name, move || {
            ran.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        s.in_set(name, "simulation").unwrap();
    }
    s.after("second", "first").unwrap();
    s.run_if("simulation", move |_| {
        checked.fetch_add(1, Ordering::Relaxed) == 0
    })
    .unwrap();
    s.run(&mut w).unwrap();
    s.run(&mut w).unwrap();
    assert_eq!(count.load(Ordering::Relaxed), 2);
    assert_eq!(ran.load(Ordering::Relaxed), 2);
}

#[test]
fn invalid_enter_graph_preserves_previous_state_and_skips_exit_actions() {
    let mut world = World::new();
    world.insert_resource(State(1u8));
    world.insert_resource(0u32);
    let mut machine = StateMachine::default();
    machine
        .on_exit(1u8)
        .add_exclusive("mark", |w| *w.resource_mut::<u32>().unwrap() += 1)
        .unwrap();
    let enter = machine.on_enter(2u8);
    enter.add(&mut world, "enter", || {}).unwrap();
    enter.before("enter", "enter").unwrap();
    assert!(matches!(
        machine.transition(&mut world, 2),
        Err(ScheduleError::Cycle(_))
    ));
    assert_eq!(world.resource::<State<u8>>(), Some(&State(1)));
    assert_eq!(world.resource::<u32>(), Some(&0));
}

#[test]
fn replacing_world_stops_exclusive_and_deferred_work_at_publication() {
    for deferred in [false, true] {
        let mut w = World::new();
        let mut s = Schedule::new();
        if deferred {
            s.add(&mut w, "replace", |commands: &mut Commands<'_>| {
                for i in 0..2 {
                    commands.queue(move |world| {
                        assert_eq!(i, 0, "second command must stay unpublished");
                        *world = World::new();
                    });
                }
            })
            .unwrap();
        } else {
            s.add_exclusive("replace", |world| *world = World::new())
                .unwrap();
        }
        s.add(&mut w, "next", |_: RemovedComponents<'_, Value>| {
            panic!("stale descriptor")
        })
        .unwrap();
        s.before("replace", "next").unwrap();
        assert!(matches!(s.run(&mut w), Err(ScheduleError::ForeignWorld)));
    }
}

#[test]
fn observer_world_replacement_rebinds_spawner_and_releases_old_dispatcher() {
    let mut w = World::new();
    let saved = Arc::new(Mutex::new(None));
    let displaced = saved.clone();
    w.insert_resource(0usize);
    w.observe::<Value>(On::Add, move |w, e| {
        if w.get::<Value>(e) == Some(&Value(1)) {
            *displaced.lock().unwrap() = Some(std::mem::take(w));
        }
    });
    w.observe::<Value>(On::Add, |w, _| *w.resource_mut::<usize>().unwrap() += 1);
    let mut writer = w.dynamic_spawner();
    writer.group(Shared(91u16));
    let key = writer.key::<Value>().unwrap();
    writer.write(key, Value(1)).unwrap();
    let displaced_entity = writer.spawn();
    assert!(matches!(
        writer.write(key, Value(2)),
        Err(StorageError::InvalidComponent(_))
    ));
    let fresh = writer.key::<Selected>().unwrap();
    writer.write(fresh, Selected).unwrap();
    let entity = writer.spawn();
    drop(writer);
    assert!(!w.contains(displaced_entity));
    assert!(w.get::<Selected>(entity).is_some());
    assert_eq!(w.shared::<u16>(entity), Some(&Shared(91)));
    let mut original = saved.lock().unwrap().take().unwrap();
    assert_eq!(original.resource::<usize>(), Some(&0));
    original.spawn((Value(2),)).unwrap();
    assert_eq!(original.resource::<usize>(), Some(&1));
}
