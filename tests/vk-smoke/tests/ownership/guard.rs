//! The submission and teardown guard needs no driver or pending GPU command to test.

use super::Unsettled;
use core::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn only_confirmed_completion_releases_the_guard() {
    let parent = Cell::new(false);
    Unsettled(Some(&parent)).settle();
    assert!(!parent.get());
    let sibling = Unsettled(Some(&parent));
    let interrupted = catch_unwind(AssertUnwindSafe(|| {
        let _pending = Unsettled(Some(&parent));
        panic!("canceled host operation");
    }));
    assert!(interrupted.is_err());
    assert!(parent.get());
    sibling.settle();
    assert!(parent.get());
}
