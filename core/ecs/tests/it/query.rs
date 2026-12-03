//! Query behavior through the public API, including tracked parallel rows.

use std::cell::Cell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use tessera_ecs::*;

#[derive(Clone, Debug)]
struct Position(i32);

impl Component for Position {}

#[derive(Clone)]
struct Speed(i32);

impl Component for Speed {}

#[derive(Clone)]
struct Effect(i32);

impl Component for Effect {
    const STORAGE: Storage = Storage::Sparse;
}

#[derive(Clone)]
struct Glow;

impl Component for Glow {
    const STORAGE: Storage = Storage::Toggle;
}

#[test]
fn cache_refreshes_and_rejects_aliases_and_foreign_worlds() {
    let mut w = World::new();
    let mut q = QueryState::<(Entity, &Position, Option<&Speed>, Has<Glow>)>::new(&mut w).unwrap();
    assert!(matches!(
        QueryState::<(&mut Position, Option<&Position>)>::new(&mut w),
        Err(QueryError::Alias(_))
    ));
    assert!(QueryState::<(&Speed, &Speed)>::new(&mut w).is_ok());
    let one = w.spawn((Position(1),)).unwrap();
    let two = w.spawn((Position(2), Speed(5), Glow)).unwrap();
    let hidden = w.spawn((Position(3), Disabled)).unwrap();
    let prefab = w.spawn((Position(4), Prefab)).unwrap();
    let mut seen = Vec::new();
    q.each(&mut w, |(e, p, s, g)| {
        seen.push((e, p.0, s.map(|v| v.0), g))
    })
    .unwrap();
    assert_eq!(seen, [(one, 1, None, false), (two, 2, Some(5), true)]);
    w.despawn(one);
    w.trim_tables(0);
    let three = w.spawn((Position(9), Speed(7))).unwrap();
    seen.clear();
    q.each_in(
        &mut w,
        &[three, two, one, hidden, prefab, three],
        |(e, p, s, g)| seen.push((e, p.0, s.map(|v| v.0), g)),
    )
    .unwrap();
    assert_eq!(
        seen,
        [
            (three, 9, Some(7), false),
            (two, 2, Some(5), true),
            (three, 9, Some(7), false)
        ]
    );
    let mut all = QueryState::<Entity, IncludeDisabled>::new(&mut w).unwrap();
    let mut n = 0;
    all.each(&mut w, |_| n += 1).unwrap();
    assert_eq!(n, 4);
    let mut foreign = World::new();
    assert_eq!(
        q.each(&mut foreign, |_| panic!("foreign row")),
        Err(QueryError::ForeignWorld)
    );
    let other = foreign.spawn_empty();
    let lookup = w.lookup::<Position>();
    assert!(lookup.get(other).is_none() && lookup.get(one).is_none());
    assert_eq!(lookup.get(three).unwrap().0, 9);
}

#[test]
fn sparse_joins_disjunction_and_toggle_membership_select_exact_rows() {
    let mut w = World::new();
    let rows = w.spawn_batch((0..100).map(|i| (Position(i),))).unwrap();
    for (i, &e) in rows.iter().enumerate() {
        if i % 7 == 0 {
            w.insert(e, Effect(i as i32)).unwrap();
        }
        if i % 3 == 0 {
            w.insert(e, Glow).unwrap();
        }
    }
    let mut q =
        QueryState::<(Entity, &mut Effect, Has<Effect>), Without<Glow>>::new(&mut w).unwrap();
    let mut seen = Vec::new();
    q.each(&mut w, |(e, mut effect, has)| {
        assert!(has);
        effect.0 += 1;
        seen.push(e);
    })
    .unwrap();
    assert_eq!(
        seen,
        rows.iter()
            .enumerate()
            .filter(|(i, _)| i % 7 == 0 && i % 3 != 0)
            .map(|(_, e)| *e)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        q.each_slices(&mut w, |_| panic!("sparse slice")),
        Err(QueryError::NotContiguous)
    );
    assert_eq!(
        q.each_slices(&mut World::new(), |_| panic!("foreign sparse slice")),
        Err(QueryError::ForeignWorld)
    );
    let mut ordered =
        QueryState::<(Has<Effect>, &mut Effect, Has<Effect>, Has<Glow>)>::new(&mut w).unwrap();
    let mut membership = Vec::new();
    ordered
        .each_in(
            &mut w,
            &[rows[7], rows[2], rows[0], rows[7]],
            |(a, _, b, glow)| {
                membership.push((a, b, glow));
            },
        )
        .unwrap();
    assert_eq!(
        membership,
        [(true, true, false), (true, true, true), (true, true, false)]
    );
    let mut either = QueryState::<Entity, Or<(With<Effect>, Enabled<Glow>)>>::new(&mut w).unwrap();
    seen.clear();
    either.each(&mut w, |e| seen.push(e)).unwrap();
    assert_eq!(
        seen,
        rows.iter()
            .enumerate()
            .filter(|(i, _)| i % 7 == 0 || i % 3 == 0)
            .map(|(_, e)| *e)
            .collect::<Vec<_>>()
    );
    assert!(QueryState::<Entity, Enabled<Position>>::new(&mut w).is_err());
}

#[test]
fn slices_and_parallel_guards_stamp_only_written_rows() {
    let mut w = World::new();
    let rows = w
        .spawn_batch((0..5000).map(|i| (Position(i), Speed(2))))
        .unwrap();
    let mut q = QueryState::<(&mut Position, &Speed)>::new(&mut w).unwrap();
    let mut changed = QueryState::<Entity, Changed<Position>>::new(&mut w).unwrap();
    let mut initialized = 0;
    changed.each(&mut w, |_| initialized += 1).unwrap();
    assert_eq!(initialized, rows.len());
    w.advance_change_tick();
    let calls = AtomicUsize::new(0);
    q.par_each(&mut w, |(mut p, s)| {
        if p.0 % 2 == 0 {
            p.0 += s.0;
            calls.fetch_add(1, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2500);
    let mut seen = Vec::new();
    changed.each(&mut w, |e| seen.push(e)).unwrap();
    assert_eq!(seen, rows.iter().step_by(2).copied().collect::<Vec<_>>());
    let tick = w.advance_change_tick();
    q.each_slices(&mut w, |(mut ps, ss)| {
        assert_eq!(ps.len(), ss.len());
        ps[0].0 = 13;
    })
    .unwrap();
    assert_eq!(w.changed_tick::<Position>(rows[4999]), Some(tick));
    w.advance_change_tick();
    let mut checked = 0;
    q.each_slices(&mut w, |(ps, _)| checked += ps.len())
        .unwrap();
    assert_eq!(checked, 5000);
    assert!(
        rows.iter()
            .all(|&e| w.changed_tick::<Position>(e) == Some(tick))
    );
    w.insert(rows[2], Glow).unwrap();
    let mut selected = QueryState::<&mut Position, Enabled<Glow>>::new(&mut w).unwrap();
    selected
        .each_slices(&mut w, |mut values| values[0].0 += 1)
        .unwrap();
    assert_eq!(w.changed_tick::<Position>(rows[2]), Some(w.change_tick()));
    assert_eq!(w.changed_tick::<Position>(rows[3]), Some(tick));
}

#[test]
fn slices_name_their_component_and_exact_table_rows() {
    let mut w = World::new();
    let rows = w
        .spawn_batch((0..6).map(|i| (Position(i), Speed(i))))
        .unwrap();
    w.spawn_batch((0..3).map(|i| (Position(10 + i),))).unwrap();
    let position = w.register::<Position>();
    let speed = w.register::<Speed>();
    let mut mutable = QueryState::<(&mut Position, Option<&Speed>)>::new(&mut w).unwrap();
    let mut tables = Vec::new();
    mutable
        .each_slices(&mut w, |(ps, ss)| {
            assert_eq!(ps.component(), position);
            if let Some(ss) = ss {
                assert_eq!((ss.component(), ss.origin()), (speed, ps.origin()));
            }
            tables.push((ps.origin(), ps.len(), ss.is_some()));
        })
        .unwrap();
    assert_eq!(
        tables.iter().map(|t| (t.1, t.2)).collect::<Vec<_>>(),
        [(6, true), (3, false)]
    );
    assert_ne!(tables[0].0, tables[1].0);
    // The shared read-only path names the same rows as the bound path.
    let mut shared = QueryState::<(&Position, &Speed)>::new(&mut w).unwrap();
    let mut origins = Vec::new();
    shared
        .each_slices(&mut w, |(ps, ss)| {
            assert_eq!((ps.component(), ss.component()), (position, speed));
            assert_eq!(ps.origin(), ss.origin());
            origins.push(ps.origin());
        })
        .unwrap();
    assert_eq!(origins, [tables[0].0]);
    // Two filtered runs of one table are different rows.
    for &i in &[1, 4, 5] {
        w.insert(rows[i], Glow).unwrap();
    }
    let mut filtered = QueryState::<(&Position, &Speed), Enabled<Glow>>::new(&mut w).unwrap();
    let mut runs = Vec::new();
    filtered
        .each_slices(&mut w, |(ps, ss)| {
            assert_eq!(ps.origin(), ss.origin());
            runs.push((ps.origin(), ps.iter().map(|p| p.0).collect::<Vec<_>>()));
        })
        .unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(
        (runs[0].1.as_slice(), runs[1].1.as_slice()),
        (&[1][..], &[4, 5][..])
    );
    assert_ne!(runs[0].0, runs[1].0);
    assert!(runs.iter().all(|run| run.0 != tables[0].0));
}

#[test]
fn shared_terms_table_values_and_independent_add_windows() {
    let mut w = World::new();
    let a = w.spawn((Position(3),)).unwrap();
    let b = w.spawn((Position(4),)).unwrap();
    w.set_shared(a, Shared(Partition(7))).unwrap();
    let mut q = QueryState::<(Entity, Shared<Partition>, TableData<u64>)>::new(&mut w).unwrap();
    q.each(&mut w, |_| panic!("no table data yet")).unwrap();
    w.set_table_data(a, TableData(23u64)).unwrap();
    let mut seen = Vec::new();
    q.each(&mut w, |(e, p, t)| seen.push((e, p.0, t.0)))
        .unwrap();
    assert_eq!(seen, [(a, Partition(7), 23)]);
    let mut first = QueryState::<Entity, Added<Effect>>::new(&mut w).unwrap();
    let mut second = QueryState::<Entity, Added<Effect>>::new(&mut w).unwrap();
    first.each(&mut w, |_| panic!("no effects yet")).unwrap();
    w.advance_change_tick();
    w.insert(b, Effect(1)).unwrap();
    for query in [&mut first, &mut second] {
        let mut found = Vec::new();
        query.each(&mut w, |e| found.push(e)).unwrap();
        assert_eq!(found, [b]);
    }
}

#[test]
fn access_declarations_capture_ticks_and_conjunctive_disjointness() {
    let mut w = World::new();
    let position = w.register::<Position>();
    let a = QueryState::<&mut Position, With<Glow>>::new(&mut w).unwrap();
    let b = QueryState::<Option<&Position>, Without<Glow>>::new(&mut w).unwrap();
    let c = QueryState::<Entity, Changed<Position>>::new(&mut w).unwrap();
    let d = QueryState::<&Position, Or<(Without<Glow>, With<Speed>)>>::new(&mut w).unwrap();
    assert!(a.access().writes(position) && c.access().reads(position));
    assert!(!a.access().conflicts(b.access()));
    assert!(a.access().conflicts(c.access()));
    assert!(a.access().conflicts(d.access()));
    let mut other = World::new();
    let foreign = other.register::<Position>();
    assert!(!a.access().writes(foreign));
}

#[test]
fn sparse_parallel_writes_follow_slots_across_archetypes_and_worker_splits() {
    let mut w = World::new();
    let rows = w.spawn_batch((0..2304).map(|i| (Position(i),))).unwrap();
    for &i in &[22usize, 76, 97, 1204, 1901] {
        w.insert(rows[i], Effect(i as i32)).unwrap();
    }
    w.set_shared(rows[76], Shared(Partition(2))).unwrap();
    w.advance_change_tick();
    let mut q = QueryState::<(&Position, &mut Effect)>::new(&mut w).unwrap();
    q.par_each(&mut w, |(p, mut e)| {
        assert_eq!(p.0, e.0);
        e.0 += 1;
    })
    .unwrap();
    for &i in &[22usize, 76, 97, 1204, 1901] {
        assert_eq!(w.get::<Effect>(rows[i]).unwrap().0, i as i32 + 1);
        assert_eq!(w.changed_tick::<Effect>(rows[i]), Some(w.change_tick()));
    }

    #[derive(Clone)]
    struct Weight(i32);

    impl Component for Weight {
        const STORAGE: Storage = Storage::Sparse;
    }

    for &i in &[1901, 72, 22] {
        w.insert(rows[i], Weight(0)).unwrap();
    }
    let sum = AtomicUsize::new(0);
    QueryState::<(&mut Weight, &mut Effect)>::new(&mut w)
        .unwrap()
        .par_each(&mut w, |(mut weight, effect)| {
            weight.0 = effect.0;
            sum.fetch_add(weight.0 as usize, Ordering::Relaxed);
        })
        .unwrap();
    assert_eq!(sum.load(Ordering::Relaxed), 23 + 1902);
    assert_eq!(w.get::<Weight>(rows[72]).unwrap().0, 0);
}

#[test]
fn scheduled_sparse_writes_follow_contiguous_table_rows_in_storage_independent_order() {
    let mut world = World::new();
    let rows = world.spawn_batch((0..8).map(|i| (Position(i),))).unwrap();
    for i in [6, 2, 5, 1, 3] {
        world.insert(rows[i], Effect(i as i32)).unwrap();
    }
    let mut schedule = Schedule::new();
    schedule
        .add(
            &mut world,
            "update",
            |mut query: Query<'_, (&Position, &mut Effect)>| {
                query.each(|(position, mut effect)| {
                    assert_eq!(effect.0, position.0);
                    if position.0 % 2 == 0 {
                        effect.0 += 10;
                    }
                });
            },
        )
        .unwrap();
    let before = world.change_tick();
    schedule.run(&mut world).unwrap();
    for (i, entity) in rows.into_iter().enumerate() {
        let active = matches!(i, 1..=3 | 5..=6);
        let changed = active && i % 2 == 0;
        assert_eq!(
            world.get::<Effect>(entity).map(|value| value.0),
            active.then_some(i as i32 + if changed { 10 } else { 0 })
        );
        assert_eq!(
            world.changed_tick::<Effect>(entity),
            active.then_some(if changed { world.change_tick() } else { before })
        );
    }
}

#[test]
fn unwinding_query_preserves_partial_writes_and_its_previous_observation_window() {
    let mut w = World::new();
    let rows = w.spawn_batch((0..3).map(|i| (Position(i),))).unwrap();
    let mut q = QueryState::<&mut Position, Changed<Position>>::new(&mut w).unwrap();
    q.each(&mut w, |_| {}).unwrap();
    w.advance_change_tick();
    w.get_mut::<Position>(rows[1]).unwrap().0 = 9;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        q.each(&mut w, |mut p| {
            p.0 += 1;
            panic!("callback");
        })
        .unwrap();
    }));
    assert!(outcome.is_err());
    let mut retry = Vec::new();
    q.each(&mut w, |p| retry.push(p.0)).unwrap();
    assert_eq!(retry, [10]);
}

#[test]
fn repeated_standalone_par_each_reuses_the_world_workers() {
    // Miri runs the same calls on fewer rows; its single reported CPU never splits.
    let (count, calls) = if cfg!(miri) { (4096, 3) } else { (100_000, 20) };
    let mut w = World::new();
    w.spawn_batch((0..count).map(|i| (Position(i), Speed(1))))
        .unwrap();
    let mut q = QueryState::<(&mut Position, &Speed)>::new(&mut w).unwrap();
    let threads = Mutex::new(HashSet::new());

    thread_local! { static SEEN: Cell<bool> = const { Cell::new(false) }; }

    for _ in 0..calls {
        q.par_each(&mut w, |(mut p, s)| {
            p.0 += s.0;
            if !SEEN.replace(true) {
                threads.lock().unwrap().insert(std::thread::current().id());
            }
        })
        .unwrap();
    }
    // Threads started per call would each add a new identity.
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    assert!(threads.lock().unwrap().len() <= available);
    let mut sum = 0i64;
    q.each(&mut w, |(p, _)| sum += i64::from(p.0)).unwrap();
    let count = i64::from(count);
    assert_eq!(sum, count * (count - 1) / 2 + count * i64::from(calls));
}

#[derive(Clone)]
struct Mass(i32);

impl Component for Mass {}

/// Rows per table: enough for a standalone split outside Miri.
fn table_rows() -> i32 {
    if cfg!(miri) { 64 } else { 3000 }
}

/// Apply one position update through `each`, `par_each` and a scheduled `par_each`, each on a
/// freshly built world, and compare every position with the expectation built beside it.
macro_rules! check_update {
    ($build:expr, $data:ty, $update:expr) => {
        for form in ["each", "par_each", "scheduled"] {
            let (mut w, rows, expected): (World, Vec<Entity>, Vec<i32>) = $build;
            match form {
                "each" => QueryState::<$data>::new(&mut w)
                    .unwrap()
                    .each(&mut w, $update)
                    .unwrap(),
                "par_each" => QueryState::<$data>::new(&mut w)
                    .unwrap()
                    .par_each(&mut w, $update)
                    .unwrap(),
                _ => {
                    let mut s = Schedule::new();
                    s.add(&mut w, "update", |mut q: Query<'_, $data>| {
                        q.par_each($update)
                    })
                    .unwrap();
                    s.run(&mut w).unwrap();
                }
            }
            let actual: Vec<i32> = rows
                .iter()
                .map(|&e| w.get::<Position>(e).unwrap().0)
                .collect();
            assert_eq!(actual, expected, "{form}");
        }
    };
}

#[test]
fn bindings_with_several_writes_or_shared_terms_match_a_serial_update() {
    let n = table_rows();
    check_update!(
        {
            let mut w = World::new();
            let mut rows = w
                .spawn_batch((0..n).map(|i| (Position(i), Speed(i % 5))))
                .unwrap();
            rows.extend(
                w.spawn_batch((0..n).map(|i| (Position(-i), Speed(3), Mass(2))))
                    .unwrap(),
            );
            let expected = (0..n)
                .map(|i| i + i % 5)
                .chain((0..n).map(|i| 6 - i))
                .collect();
            (w, rows, expected)
        },
        (&mut Position, &mut Speed, Option<&Mass>),
        |(mut p, mut s, m)| {
            p.0 += s.0 * m.map_or(1, |m| m.0);
            s.0 += 1;
        }
    );
    // Even leaves name a middle row, whose Speed is the nearest; odd leaves name a root; every
    // seventh has no parent and is skipped. Middle rows read their root, not their own Speed.
    check_update!(
        {
            let mut w = World::new();
            let roots: Vec<_> = (1..=4).map(|i| w.spawn((Speed(i),)).unwrap()).collect();
            let mut rows = w.spawn_batch((0..n).map(|i| (Position(i),))).unwrap();
            let middle = w
                .spawn_batch((0..n).map(|i| (Position(i), Speed(100))))
                .unwrap();
            let mut expected = Vec::new();
            for (at, &leaf) in rows.iter().enumerate() {
                let i = at as i32;
                expected.push(if i % 7 == 0 {
                    i
                } else if i % 2 == 0 {
                    w.relate::<ChildOf>(leaf, middle[at]).unwrap();
                    i + 100
                } else {
                    w.relate::<ChildOf>(leaf, roots[at % 4]).unwrap();
                    i + i % 4 + 1
                });
            }
            for (at, &e) in middle.iter().enumerate() {
                w.relate::<ChildOf>(e, roots[at % 4]).unwrap();
                expected.push(at as i32 + at as i32 % 4 + 1);
            }
            rows.extend(middle);
            (w, rows, expected)
        },
        (&mut Position, Up<ChildOf, Speed>),
        |(mut p, s)| p.0 += s.0
    );
    check_update!(
        {
            let mut w = World::new();
            let rows = w.spawn_batch((0..n).map(|i| (Position(i),))).unwrap();
            for (i, &e) in rows.iter().enumerate() {
                if i % 3 == 0 {
                    w.insert(e, Effect(i as i32)).unwrap();
                }
                if i % 4 == 0 {
                    w.insert(e, Glow).unwrap();
                }
            }
            let expected = (0..n)
                .map(|i| i + if i % 3 == 0 { i } else { 0 } + i32::from(i % 4 == 0))
                .collect();
            (w, rows, expected)
        },
        (&mut Position, Option<&Effect>, Has<Glow>),
        |(mut p, e, glow)| p.0 += e.map_or(0, |e| e.0) + i32::from(glow)
    );
}

#[test]
fn inherited_dense_and_sparse_values_bind_beside_a_write() {
    let n = table_rows();
    check_update!(
        {
            let mut w = World::new();
            let base = w.spawn_prefab((Speed(3), Effect(4))).unwrap();
            let mut rows = Vec::new();
            let mut expected = Vec::new();
            for i in 0..n {
                let e = w.instantiate(base).unwrap();
                w.insert(e, Position(i)).unwrap();
                let speed = if i % 5 == 0 { 10 } else { 3 };
                let effect = if i % 6 == 0 { 20 } else { 4 };
                if speed != 3 {
                    w.insert(e, Speed(speed)).unwrap();
                }
                if effect != 4 {
                    w.insert(e, Effect(effect)).unwrap();
                }
                rows.push(e);
                expected.push(i + speed + effect);
            }
            (w, rows, expected)
        },
        (&mut Position, Inherit<Speed>, Inherit<Effect>),
        |(mut p, s, e)| p.0 += s.0 + e.0
    );
}
