//! Arm Luau's interrupt only when a host invocation reaches its wall-clock deadline.

use mlua::luau::InterruptHandle;
use mlua::{Error, Function, Lua, MultiValue, Result, Table, Value};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "../tests/boundaries/deadline.rs"]
mod tests;

/// Error text for a script stopped at its deadline.
const DEADLINE_EXCEEDED: &str = "script deadline exceeded";

/// How often an expired deadline re-arms the interrupt until the host regains control.
const REARM_INTERVAL: Duration = Duration::from_millis(1);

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
    /// Cancellation remains visible until the host regains control.
    Expired,
    /// The owning module has released the timer.
    Closed,
}

impl Watchdog {
    /// Start an idle timer. The normal script path runs without a per-instruction hook.
    pub(super) fn new(lua: &Lua) -> Result<Self> {
        let interrupt = lua.set_interrupt_oneshot(|_| Err(Error::runtime(DEADLINE_EXCEEDED)));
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
                            let wait = end.saturating_duration_since(Instant::now());
                            if wait.is_zero() {
                                *guard = State::Expired;
                                continue;
                            }
                            guard = wake.wait_timeout(guard, wait).unwrap().0;
                        }
                        State::Expired => {
                            alarm.arm();
                            guard = wake.wait_timeout(guard, REARM_INTERVAL).unwrap().0;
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

    /// Check at host-controlled boundaries, including after synchronous compilation.
    pub(super) fn check(&self) -> Result<()> {
        check(*self.state.0.lock().unwrap())
    }

    /// Preserve ordinary protected-call results while propagating host cancellation.
    pub(super) fn install_protection(&self, lua: &Lua, globals: &Table) -> Result<()> {
        let guard = |function: Function| {
            let state = self.state.clone();
            lua.create_function(move |_, args: MultiValue| {
                check(*state.0.lock().unwrap())?;
                let result = function.call::<MultiValue>(args);
                check(*state.0.lock().unwrap())?;
                result
            })
        };
        globals.raw_set("pcall", guard(globals.raw_get("pcall")?)?)?;
        let xpcall: Function = globals.raw_get("xpcall")?;
        let state = self.state.clone();
        let dispatch = lua.create_function(move |lua, mut args: MultiValue| {
            if let Some(Value::Function(handler)) = args.get(1) {
                let handler = handler.clone();
                let state = state.clone();
                args[1] = Value::Function(lua.create_function(move |_, error: Value| {
                    check(*state.0.lock().unwrap())?;
                    let result = handler.call::<Value>(error);
                    check(*state.0.lock().unwrap())?;
                    result
                })?);
            }
            xpcall.call::<MultiValue>(args)
        })?;
        globals.raw_set("xpcall", guard(dispatch)?)
    }

    /// Execute under one deadline, also rejecting late results from protected script calls.
    pub(super) fn run<T>(
        &self,
        timeout: Duration,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| Error::runtime("invalid timeout"))?;
        let _scope = {
            let mut state = self.state.0.lock().unwrap();
            check(*state)?;
            let parent = *state;
            let end = match parent {
                State::Running(active) => end.min(active),
                State::Idle => end,
                State::Expired | State::Closed => return Err(Error::runtime("inactive watchdog")),
            };
            *state = State::Running(end);
            self.state.1.notify_one();
            Scope {
                watchdog: self,
                parent,
            }
        };
        let result = action();
        self.check()?;
        result
    }
}

/// Reject elapsed deadlines even if the timer worker has yet to wake.
fn check(state: State) -> Result<()> {
    if state.expired() {
        return Err(Error::runtime(DEADLINE_EXCEEDED));
    }
    Ok(())
}

impl State {
    /// Include deadlines reached before the worker's next wakeup.
    fn expired(self) -> bool {
        matches!(self, State::Expired)
            || matches!(self, State::Running(end) if Instant::now() >= end)
    }
}

/// The Rust call stack owns the deadlines suspended by nested execution.
struct Scope<'a> {
    /// VM whose effective deadline is protected by this guard.
    watchdog: &'a Watchdog,
    /// State to resume when this invocation finishes or unwinds.
    parent: State,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let mut state = self.watchdog.state.0.lock().unwrap();
        *state = if matches!(self.parent, State::Idle) {
            self.watchdog.interrupt.disarm();
            State::Idle
        } else if state.expired() {
            self.watchdog.interrupt.arm();
            State::Expired
        } else {
            self.parent
        };
        self.watchdog.state.1.notify_one();
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        *self.state.0.lock().unwrap() = State::Closed;
        self.state.1.notify_one();
        self.worker.take().unwrap().join().expect("watchdog worker");
    }
}
