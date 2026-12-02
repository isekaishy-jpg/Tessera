//! Check borrowed worker completion, panic propagation, reuse, shutdown and admission.

use super::*;

#[test]
fn both_panic_paths_join_and_the_pool_can_reuse_the_worker() {
    let pool = OnceLock::new();
    let budget = Workers::admit(&pool, 2, &[0, 0]);
    let mut caller = 0;
    let mut remote = 0;
    let mut first = None;
    let panic = catch_unwind(AssertUnwindSafe(|| {
        budget.join(
            || panic!("caller"),
            || {
                remote += 1;
                first = Some(thread::current().id());
            },
        )
    }));
    assert!(panic.is_err());
    let panic = catch_unwind(AssertUnwindSafe(|| {
        budget.join(
            || caller += 1,
            || {
                remote += 1;
                panic!("worker")
            },
        )
    }));
    assert!(panic.is_err());
    budget.join(
        || caller += 1,
        || {
            assert_eq!(first, Some(thread::current().id()));
            remote += 1;
        },
    );
    assert_eq!((caller, remote), (2, 3));
    let budget = Workers::admit(&pool, 4, &[0; 4]);
    let mut groups = [0; 4];
    budget.groups(&mut groups, &|group| *group += 1);
    assert_eq!(groups, [1; 4]);
    let large = OnceLock::new();
    let budget = Workers::all(&large, usize::MAX);
    budget.join(|| {}, || {});
    assert_eq!(
        large
            .get()
            .unwrap()
            .queue
            .state
            .lock()
            .unwrap()
            .threads
            .len(),
        1
    );
}

#[test]
fn admission_counts_each_weight_within_the_cap_and_keeps_the_caller() {
    let pool = OnceLock::new();
    let limit = |cap, weights: &[usize]| Workers::admit(&pool, cap, weights).limit;
    assert_eq!(limit(6, &[1_000_000]), 6);
    assert_eq!(limit(4, &[100_000]), 2);
    assert_eq!(limit(6, &[10, 10]), 2);
    assert_eq!(limit(6, &[]), 1);
    assert_eq!(limit(1, &[1_000_000, 1_000_000]), 1);
    assert_eq!(Workers::all(&pool, 0).limit, 1);
    assert!(pool.get().is_none(), "admission alone starts no thread");
}
