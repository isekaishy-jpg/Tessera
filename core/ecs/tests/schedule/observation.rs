//! Change observation across schedules, state entries, world moves and undo.

use super::*;

#[test]
fn ordered_readers_observe_each_later_write_once() {
    for run in [Schedule::run, Schedule::run_sequential] {
        let mut world = World::new();
        let entity = world.spawn((Value(7),)).unwrap();
        let mut schedule = Schedule::new();
        let mut logs = Vec::new();
        for name in ["before", "after"] {
            let samples = Arc::new(Mutex::new(Vec::new()));
            let log = samples.clone();
            schedule
                .add(
                    &mut world,
                    name,
                    move |mut query: Query<'_, &Value, Changed<Value>>| {
                        log.lock().unwrap().push(query.get(entity).map(|v| v.0));
                    },
                )
                .unwrap();
            logs.push(samples);
        }
        schedule
            .add(&mut world, "increment", |mut q: Query<'_, &mut Value>| {
                q.each(|mut value| value.0 += 1);
            })
            .unwrap();
        schedule.after("increment", "before").unwrap();
        schedule.after("after", "increment").unwrap();
        schedule.unless("increment", RunFlags::HEADLESS).unwrap();
        schedule.unless("before", RunFlags::SERVER).unwrap();
        for flags in [
            RunFlags::default(),
            RunFlags::default(),
            RunFlags::SERVER,
            RunFlags::HEADLESS,
            RunFlags::HEADLESS,
        ] {
            world.insert_resource(flags);
            run(&mut schedule, &mut world).unwrap();
        }
        assert_eq!(*logs[0].lock().unwrap(), [Some(7), Some(8), Some(10), None]);
        assert_eq!(
            *logs[1].lock().unwrap(),
            [Some(8), Some(9), Some(10), None, None]
        );
        world.get_mut::<Value>(entity).unwrap().0 = 20;
        run(&mut schedule, &mut world).unwrap();
        assert_eq!(logs[1].lock().unwrap().last(), Some(&Some(20)));
    }
}

#[test]
fn nested_observer_sees_its_deferred_spawn_on_next_entry() {
    let mut world = World::new();
    let mut machine = StateMachine::default();
    let samples = Arc::new(Mutex::new(Vec::new()));
    let log = samples.clone();
    machine
        .on_enter(true)
        .add(
            &mut world,
            "collect",
            move |mut added: Query<'_, &Value, Added<Value>>,
                  cmd: &mut Commands<'_>,
                  mut once: Local<'_, bool>| {
                let mut values = Vec::new();
                added.each(|value| values.push(value.0));
                log.lock().unwrap().push(values);
                if !*once {
                    cmd.spawn((Value(11),));
                    *once = true;
                }
            },
        )
        .unwrap();
    for next in [true, false, true, false, true] {
        assert!(machine.transition(&mut world, next).unwrap());
    }
    assert_eq!(*samples.lock().unwrap(), [vec![], vec![11], vec![]]);
}

#[test]
fn structural_query_tracks_incoming_rows_and_restored_live_owners() {
    let mut dest = World::new();
    let resident = dest.spawn((Value(10),)).unwrap();
    let mut schedule = Schedule::new();
    let rows = Arc::new(Mutex::new(Vec::new()));
    let output = rows.clone();
    schedule
        .add(
            &mut dest,
            "collect",
            move |mut query: Query<'_, (Entity, &Value)>| {
                let mut output = output.lock().unwrap();
                output.clear();
                query.each(|(e, value)| output.push((e, value.0)));
            },
        )
        .unwrap();
    let mut check = |dest: &mut World, expected: &[(Entity, i32)]| {
        schedule.run(dest).unwrap();
        let actual = rows.lock().unwrap();
        assert_eq!(actual.len(), expected.len());
        assert!(expected.iter().all(|e| actual.contains(e)));
    };
    check(&mut dest, &[(resident, 10)]);
    let mut source = World::new();
    let moved = source.spawn((Value(20),)).unwrap();
    let moved = source.move_to(&mut dest, &[moved]).unwrap()[0];
    check(&mut dest, &[(resident, 10), (moved, 20)]);
    dest.begin_undo().unwrap();
    dest.insert(moved, Disabled).unwrap();
    dest.insert(resident, Disabled).unwrap();
    dest.end_undo().unwrap();
    check(&mut dest, &[]);
    assert!(dest.undo().unwrap());
    check(&mut dest, &[(moved, 20), (resident, 10)]);
    assert!(dest.redo().unwrap());
    check(&mut dest, &[]);
    let last = source.spawn((Value(33),)).unwrap();
    let incoming = source.move_to(&mut dest, &[last]).unwrap()[0];
    check(&mut dest, &[(incoming, 33)]);
}

#[test]
fn a_moved_world_discards_unfinished_dispatch_before_its_next_operation() {
    let mut world = World::new();
    let saved = Arc::new(Mutex::new(None));
    let destination = saved.clone();
    let values = Arc::new(Mutex::new(Vec::new()));
    let log = values.clone();
    world.observe::<Value>(On::Add, move |w, e| {
        let value = w.get::<Value>(e).unwrap().0;
        log.lock().unwrap().push(value);
        if value == 1 {
            w.spawn((Value(2),)).unwrap();
            *destination.lock().unwrap() = Some(std::mem::take(w));
        }
    });
    world.spawn((Value(1),)).unwrap();
    let mut original = saved.lock().unwrap().take().unwrap();
    original.spawn((Value(3),)).unwrap();
    assert_eq!(*values.lock().unwrap(), [1, 3]);
}

#[test]
fn an_observer_registered_during_dispatch_sees_only_later_notices() {
    let mut world = World::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = log.clone();
    world.observe::<Value>(On::Add, move |w, e| {
        let value = w.get::<Value>(e).unwrap().0;
        first.lock().unwrap().push(("first", value));
        if value == 1 {
            let late = first.clone();
            w.observe::<Value>(On::Add, move |w, e| {
                late.lock()
                    .unwrap()
                    .push(("late", w.get::<Value>(e).unwrap().0));
            });
        }
    });
    let second = log.clone();
    world.observe::<Value>(On::Add, move |w, e| {
        second
            .lock()
            .unwrap()
            .push(("second", w.get::<Value>(e).unwrap().0));
    });
    // One dispatch carries both notices; the registration lands while the first is delivered.
    world.spawn_batch((1..=2).map(|i| (Value(i),))).unwrap();
    world.spawn((Value(3),)).unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        [
            ("first", 1),
            ("second", 1),
            ("first", 2),
            ("second", 2),
            ("late", 2),
            ("first", 3),
            ("second", 3),
            ("late", 3),
        ]
    );
}
