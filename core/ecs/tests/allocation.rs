//! Extraction and observer dispatch allocate per operation, not per value, and steady rollback
//! records allocate per table, not per changed column.
//!
//! Each extraction and dispatch case runs twice, the second run handling more values than the
//! first, and counts the allocations on the test thread. Boxing each value or copying a handler
//! list per notice would add at least one allocation per extra value; amortized growth of tables
//! and logs adds a few. The threshold sits between the two. The rollback case changes one or both
//! tracked columns before each record, and both runs make the same allocations because a changed
//! column refills a spare buffer.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tessera_ecs::reflect::{Record, RuntimeSchema, RuntimeType};
use tessera_ecs::*;

/// Counts allocations and reallocations made on the current thread while counting is on.
struct Counting;

thread_local! {
    /// `Some(count)` while counting. A const initializer keeps the slot itself from allocating.
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Count one allocation if this thread is counting.
fn note() {
    // `try_with` ignores calls made while thread-local storage is torn down.
    let _ = COUNT.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n + 1));
        }
    });
}

// SAFETY: every call forwards to `System` unchanged; counting touches no allocator state.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the caller upholds `alloc`'s contract, which `System` shares.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: as for `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note();
        // SAFETY: as for `alloc`; `ptr` came from this allocator, which is `System`.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: as for `realloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocations `run` makes on this thread.
fn allocations(run: impl FnOnce()) -> usize {
    COUNT.with(|count| count.set(Some(0)));
    run();
    COUNT.with(|count| count.take()).unwrap()
}

/// Rows per case.
const N: usize = 256;

#[derive(Clone, Copy)]
struct Weight(u32);

impl Component for Weight {}

#[derive(Clone, Copy)]
struct Mass(u32);

impl Component for Mass {}

#[derive(Clone, Copy)]
struct Speed(u32);

impl Component for Speed {}

#[derive(Clone, Copy)]
struct Score(u32);

impl Component for Score {
    const STORAGE: Storage = Storage::Sparse;
}

enum Follows {}

impl Relation for Follows {
    const EXCLUSIVE: bool = true;
}

/// Allocations of typed removal over `rows` rows.
fn typed_removal(rows: usize) -> usize {
    let mut w = World::new();
    let all = w
        .spawn_batch((0..rows as u32).map(|i| (Weight(i), Mass(i))))
        .unwrap();
    allocations(|| {
        for (i, &e) in (0..).zip(&all) {
            assert_eq!(w.remove::<Weight>(e).map(|v| v.0), Some(i));
        }
    })
}

/// Allocations of despawning `N` rows with one sparse and one dense value, or three when `wide`.
fn despawn(wide: bool) -> usize {
    let mut w = World::new();
    let all = if wide {
        w.spawn_batch((0..N as u32).map(|i| (Weight(i), Mass(i), Speed(i), Score(i))))
    } else {
        w.spawn_batch((0..N as u32).map(|i| (Weight(i), Score(i))))
    }
    .unwrap();
    // Every extra column holds a value the despawn has to retire.
    for (i, &e) in (0..).zip(&all) {
        assert_eq!(w.get::<Score>(e).map(|s| s.0), Some(i));
        if wide {
            assert_eq!(w.get::<Mass>(e).map(|m| m.0), Some(i));
            assert_eq!(w.get::<Speed>(e).map(|s| s.0), Some(i));
        }
    }
    allocations(|| {
        for &e in &all {
            assert!(w.despawn(e));
        }
    })
}

/// Allocations of despawning `N` rows of one dense runtime record without string or entity
/// leaves, or of three when `wide`. Such records live in contiguous columns, not one box per
/// row.
fn record_despawn(wide: bool) -> usize {
    let mut w = World::new();
    let names: &[&str] = if wide {
        &["Weight", "Mass", "Speed"]
    } else {
        &["Weight"]
    };
    let scalar = || RuntimeSchema {
        size: 4,
        align: 4,
        root: RuntimeType::U32,
    };
    let ids: Vec<_> = names
        .iter()
        .map(|name| w.reflect_dynamic(name, scalar()).unwrap())
        .collect();
    let all: Vec<_> = (0..N as u32)
        .map(|i| {
            let e = w.spawn_empty();
            for &id in &ids {
                w.insert_record(e, id, Record::from(i.to_le_bytes().as_slice()))
                    .unwrap();
            }
            e
        })
        .collect();
    allocations(|| {
        for &e in &all {
            assert!(w.despawn(e));
        }
    })
}

/// Allocations of despawning one target that `sources` sources follow.
fn target_cleanup(sources: usize) -> usize {
    let mut w = World::new();
    let target = w.spawn_empty();
    for i in 0..sources as u32 {
        let source = w.spawn((Weight(i),)).unwrap();
        w.relate::<Follows>(source, target).unwrap();
    }
    allocations(|| assert!(w.despawn(target)))
}

/// Allocations of inserting into `rows` empty entities that two `On::Add` observers watch.
fn observed_insert(rows: usize) -> usize {
    let mut w = World::new();
    let notices = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 {
        let count = notices.clone();
        w.observe::<Weight>(On::Add, move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
        });
    }
    let all: Vec<_> = (0..rows).map(|_| w.spawn_empty()).collect();
    let made = allocations(|| {
        for (i, &e) in (0..).zip(&all) {
            assert!(w.insert(e, Weight(i)).unwrap().is_none());
        }
    });
    assert_eq!(notices.load(Ordering::Relaxed), 2 * rows);
    made
}

/// Allocations of eight records of a warm, full rollback ring over two tables, each after
/// changing one or both tracked components.
fn steady_records(both: bool) -> usize {
    let mut w = World::new();
    let rows = w
        .spawn_batch((0..N as u32).map(|i| (Weight(i), Mass(i))))
        .unwrap();
    for &e in &rows[N / 2..] {
        w.set_shared(e, Shared(1u8)).unwrap();
    }
    let mut history = History::new(4).unwrap();
    history.track::<Weight>(&mut w).unwrap();
    history.track::<Mass>(&mut w).unwrap();
    let mut frame = 0;
    let mut advance = |w: &mut World, history: &mut History| {
        for &e in &rows {
            w.get_mut::<Weight>(e).unwrap().0 += 1;
            if both {
                w.get_mut::<Mass>(e).unwrap().0 += 1;
            }
        }
        history.record(w, frame).unwrap();
        frame += 1;
    };
    // Fill the ring and evict a few frames so every changed column has a spare buffer.
    for _ in 0..8 {
        advance(&mut w, &mut history);
    }
    allocations(|| {
        for _ in 0..8 {
            advance(&mut w, &mut history);
        }
    })
}

/// Check each case: (name, allocations with fewer values, with more values, extra values).
fn assert_per_operation(cases: &[(&str, usize, usize, usize)]) {
    for &(case, fewer, more, values) in cases {
        let extra = more.saturating_sub(fewer);
        assert!(
            extra < N / 4,
            "{case}: {fewer} then {more} allocations ({extra} extra for {values} extra values)"
        );
    }
}

#[test]
fn extraction_allocates_per_operation_not_per_value() {
    assert_per_operation(&[
        ("typed removal", typed_removal(N), typed_removal(2 * N), N),
        ("despawn", despawn(false), despawn(true), 2 * N),
        (
            "record despawn",
            record_despawn(false),
            record_despawn(true),
            2 * N,
        ),
        (
            "target cleanup",
            target_cleanup(N),
            target_cleanup(2 * N),
            N,
        ),
    ]);
}

#[test]
fn steady_rollback_records_allocate_per_table_not_per_column() {
    assert_eq!(steady_records(false), steady_records(true));
}

#[test]
fn observer_dispatch_allocates_per_operation_not_per_notice() {
    assert_per_operation(&[(
        "observed insert",
        observed_insert(N),
        observed_insert(2 * N),
        N,
    )]);
}
