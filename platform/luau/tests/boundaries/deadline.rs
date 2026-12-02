//! Deadline ownership on finite host calls, without scheduling or interrupt timing assumptions.

use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn nested_scopes_preserve_the_parent_and_propagate_expiration() {
    let lua = Lua::new();
    let timer = Watchdog::new(&lua).unwrap();
    let active = || match *timer.state.0.lock().unwrap() {
        State::Running(end) => end,
        _ => panic!("expected an active deadline"),
    };
    let timeout = Duration::from_secs(100);
    let result = timer.run(timeout, || {
        let parent = active();
        timer.run(timeout * 2, || {
            assert_eq!(active(), parent);
            Ok(())
        })?;
        assert_eq!(active(), parent);
        let error = timer.run(timeout / 2, || {
            assert!(active() < parent);
            Err::<(), _>(Error::runtime("ordinary error"))
        });
        assert!(error.unwrap_err().to_string().contains("ordinary error"));
        assert_eq!(active(), parent);
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            timer.run::<()>(timeout, || panic!("ordinary host unwind"))
        }));
        assert!(unwind.is_err());
        assert_eq!(active(), parent);

        let late = timer.run(timeout, || {
            *timer.state.0.lock().unwrap() = State::Running(Instant::now());
            Ok(())
        });
        assert!(late.is_err());
        assert!(timer.check().is_err());
        assert!(
            timer
                .run::<()>(timeout, || panic!("expired parent entered"))
                .is_err()
        );
        Ok(())
    });
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("deadline exceeded")
    );
    assert!(matches!(*timer.state.0.lock().unwrap(), State::Idle));
    assert_eq!(timer.run(timeout, || Ok(7)).unwrap(), 7);
}
