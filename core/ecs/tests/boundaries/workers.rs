//! Check borrowed worker completion, panic propagation, reuse and shutdown.

use super::*;

#[test]
fn both_panic_paths_join_and_the_schedule_can_reuse_the_worker() {
    let mut pool = OnceLock::new();
    let budget = Workers::frame(&mut pool, 2, 2, 0);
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
    let budget = Workers::frame(&mut pool, 4, 4, 0);
    let mut groups = [0; 4];
    budget.groups(&mut groups, &|group| *group += 1);
    assert_eq!(groups, [1; 4]);
    let mut large = OnceLock::new();
    let budget = Workers::frame(&mut large, usize::MAX, 32_000, 2_000_000);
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
