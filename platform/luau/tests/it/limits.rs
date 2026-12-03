//! Deadlines, the heap limit and range calls through the public VM API.

use std::panic::resume_unwind;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;
use tessera_luau::{Error, Execution, MAX_EXACT_INTEGER, Script, ScriptLimits};

/// Entry points that loop, catch, record call numbers and allocate.
const MODULE: &str = r#"
local seen = {}
local function spin()
    while true do end
end
return {
    spin = spin,
    guarded = function()
        pcall(spin)
    end,
    record = function(number)
        if number == 13 then
            error("stop at 13")
        end
        table.insert(seen, number)
    end,
    seen = function()
        return seen
    end,
    allocate = function(bytes)
        return buffer.len(buffer.create(bytes))
    end,
}
"#;

/// Run `check` on its own thread and fail if it does not finish in time, so a missing
/// deadline fails the test instead of hanging it.
fn bounded(check: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || {
        check();
        let _ = done.send(());
    });
    match finished.recv_timeout(Duration::from_secs(10)) {
        Ok(()) => worker.join().unwrap(),
        Err(RecvTimeoutError::Disconnected) => resume_unwind(worker.join().unwrap_err()),
        Err(RecvTimeoutError::Timeout) => panic!("host did not regain control"),
    }
}

/// Assert that an invocation ended at the deadline.
fn expired<T: std::fmt::Debug>(result: Result<T, Error>) {
    let error = result.unwrap_err();
    assert!(error.to_string().contains("deadline"), "{error}");
}

#[test]
fn deadlines_return_control_and_leave_the_vm_usable() {
    bounded(|| {
        for execution in [Execution::Interpreter, Execution::NativeIfAvailable] {
            let limits = ScriptLimits {
                timeout: Duration::from_millis(40),
                ..Default::default()
            };
            let script = Script::new(MODULE, execution, limits).unwrap();
            let spin = script.entry("spin").unwrap();
            expired(script.run(|| spin.call::<()>(())));
            let guarded = script.entry("guarded").unwrap();
            expired(script.run(|| guarded.call::<()>(())));
            expired(script.call_range(&spin, 0, 1));
            let allocate = script.entry("allocate").unwrap();
            assert_eq!(script.run(|| allocate.call::<usize>(16)).unwrap(), 16);
        }
    });
}

#[test]
fn call_range_calls_each_number_in_order_and_stops_at_the_first_error() {
    let script = Script::new(MODULE, Execution::Interpreter, ScriptLimits::default()).unwrap();
    let record = script.entry("record").unwrap();
    script.call_range(&record, 10, 3).unwrap();
    script.call_range(&record, 0, 0).unwrap();
    let error = script.call_range(&record, 11, 5).unwrap_err();
    assert!(error.to_string().contains("stop at 13"), "{error}");
    for (first, count) in [(MAX_EXACT_INTEGER, 2), (u64::MAX, 1)] {
        let error = script.call_range(&record, first, count).unwrap_err();
        assert!(error.to_string().contains("exact Luau numbers"), "{error}");
    }
    script.call_range(&record, MAX_EXACT_INTEGER, 1).unwrap();
    let seen = script.entry("seen").unwrap();
    let seen = script.run(|| seen.call::<Vec<f64>>(())).unwrap();
    let max = MAX_EXACT_INTEGER as f64;
    assert_eq!(seen, [10.0, 11.0, 12.0, 11.0, 12.0, max]);
}

#[test]
fn the_heap_limit_fails_one_allocation_and_keeps_the_vm() {
    let limits = ScriptLimits {
        memory_bytes: 4 << 20,
        ..Default::default()
    };
    let script = Script::new(MODULE, Execution::Interpreter, limits).unwrap();
    let allocate = script.entry("allocate").unwrap();
    let error = script.run(|| allocate.call::<usize>(8 << 20)).unwrap_err();
    assert!(matches!(error, Error::MemoryError(_)), "{error}");
    assert_eq!(script.run(|| allocate.call::<usize>(1024)).unwrap(), 1024);
}
