//! Arm Luau's interrupt only when a host invocation reaches its wall-clock deadline.
use mlua::{Error, Lua, Result, luau::InterruptHandle};
use std::{
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// One sleeping watchdog per VM, shared across module evaluation and all later calls.
pub(super) struct Watchdog {
    /// Locked state serializes timer expiration, disarming, and the next invocation.
    state: Arc<(Mutex<State>, Condvar)>,
    /// Thread-safe handle for the VM's cooperative interrupt.
    interrupt: InterruptHandle,
    /// Worker joined before the watchdog is destroyed.
    worker: Option<JoinHandle<()>>,
}

/// Lifecycle and current expiration.
#[derive(Clone, Copy)]
enum State {
    /// No host invocation is borrowing the VM.
    Idle,
    /// Interrupt execution when the monotonic clock reaches this instant.
    Running(Instant),
    /// The owning module has released the timer.
    Closed,
}

impl Watchdog {
    /// Start an idle timer. The normal script path runs without a per-instruction hook.
    pub fn new(lua: &Lua) -> Result<Self> {
        let interrupt =
            lua.set_interrupt_oneshot(|_| Err(Error::runtime("script deadline exceeded")));
        let state = Arc::new((Mutex::new(State::Idle), Condvar::new()));
        let shared = state.clone();
        let alarm = interrupt.clone();
        let worker = thread::Builder::new()
            .name("luau-deadline".into())
            .spawn(move || {
                let (lock, wake) = &*shared;
                let mut guard = lock.lock().unwrap();
                loop {
                    match *guard {
                        State::Closed => break,
                        State::Idle => guard = wake.wait(guard).unwrap(),
                        State::Running(end) => {
                            let mut wait = end.saturating_duration_since(Instant::now());
                            if wait.is_zero() {
                                alarm.arm();
                                wait = Duration::from_millis(1);
                            }
                            guard = wake.wait_timeout(guard, wait).unwrap().0;
                        }
                    }
                }
            })
            .map_err(Error::external)?;
        Ok(Self {
            state,
            interrupt,
            worker: Some(worker),
        })
    }

    /// Execute under one deadline, also rejecting late results from protected script calls.
    pub fn run<T>(&self, timeout: Duration, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| Error::runtime("invalid timeout"))?;
        {
            *self.state.0.lock().unwrap() = State::Running(end);
            self.state.1.notify_one();
        }
        let reset = Reset(self);
        let result = action();
        drop(reset);
        if Instant::now() >= end {
            Err(Error::runtime("script deadline exceeded"))
        } else {
            result
        }
    }
}

/// Clears pending interrupts on both ordinary return and unwind.
struct Reset<'a>(&'a Watchdog);
impl Drop for Reset<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.0.lock().unwrap();
        *state = State::Idle;
        self.0.interrupt.disarm();
        self.0.state.1.notify_one();
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        *self.state.0.lock().unwrap() = State::Closed;
        self.state.1.notify_one();
        self.worker.take().unwrap().join().expect("watchdog worker");
    }
}
