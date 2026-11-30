//! Scoped jobs share a schedule-owned pool. The calling thread runs its own group.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::thread;

#[cfg(test)]
#[path = "../../../tests/boundaries/workers.rs"]
mod tests;

/// Jobs are submitted only by join, which waits for their borrowed work to finish.
struct Job {
    /// Borrowed work whose lifetime is bounded by the submitting join.
    run: Box<dyn FnOnce() + Send>,
    /// Sent only after the boxed call and all of its captures have left the stack.
    finished: mpsc::SyncSender<thread::Result<()>>,
}

/// A schedule grows its pool only when a submitted branch needs another worker.
#[derive(Default)]
struct State {
    /// Jobs published by joins that still own the borrowed inputs.
    jobs: VecDeque<Job>,
    /// Handles are taken and joined at schedule shutdown.
    threads: Vec<thread::JoinHandle<()>>,
    /// Set only when the schedule has no outstanding invocations.
    closed: bool,
}

/// Schedule-owned work and the workers waiting for it.
#[derive(Default)]
struct Queue {
    /// Protects job publication and thread creation together.
    state: Mutex<State>,
    /// Number of jobs queued or running. Completed jobs release their worker before signaling.
    occupied: std::sync::atomic::AtomicUsize,
    /// Wakes a worker on submission or all workers on shutdown.
    ready: Condvar,
}

impl Queue {
    /// Run borrowed jobs outside the queue lock and signal after their captures are dropped.
    fn serve(&self) {
        loop {
            let mut state = self.state.lock().unwrap();
            let job = loop {
                if let Some(job) = state.jobs.pop_front() {
                    break job;
                }
                if state.closed {
                    return;
                }
                state = self.ready.wait(state).unwrap();
            };
            drop(state);
            let outcome = catch_unwind(AssertUnwindSafe(job.run));
            self.occupied
                .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            let _ = job.finished.send(outcome);
        }
    }
}

/// Idle threads belong to the schedule and are joined when it releases the pool.
#[derive(Default)]
pub(super) struct Pool {
    /// Shared only with this schedule's workers.
    queue: Arc<Queue>,
}

impl Pool {
    /// Run one branch on the caller and join the borrowed worker branch before propagating panic.
    fn join(&self, capacity: usize, caller: impl FnOnce(), worker: impl FnOnce() + Send) {
        let (finished, result) = mpsc::sync_channel(1);
        let run: Box<dyn FnOnce() + Send + '_> = Box::new(worker);
        {
            let mut state = self.queue.state.lock().unwrap();
            let started = state.threads.len();
            if started < capacity
                && self
                    .queue
                    .occupied
                    .load(std::sync::atomic::Ordering::Relaxed)
                    >= started
            {
                let queue = self.queue.clone();
                let thread = thread::Builder::new()
                    .name(format!("tessera-ecs-{started}"))
                    .spawn(move || queue.serve());
                match thread {
                    Ok(handle) => state.threads.push(handle),
                    Err(error) => {
                        drop(state);
                        panic!("could not start ECS worker: {error}");
                    }
                }
            }
            // SAFETY: no handle escapes join. After publication both normal return and a caller
            // panic pass through recv below. The worker consumes all borrowed captures before
            // it signals completion. Before publication, dropping the box just drops the loan.
            let run = unsafe {
                std::mem::transmute::<
                    Box<dyn FnOnce() + Send + '_>,
                    Box<dyn FnOnce() + Send + 'static>,
                >(run)
            };
            state.jobs.push_back(Job { run, finished });
            self.queue
                .occupied
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.queue.ready.notify_one();
        let local = catch_unwind(AssertUnwindSafe(caller));
        let remote = result.recv().expect("worker exited without completing");
        if let Err(panic) = local.and(remote) {
            resume_unwind(panic);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let handles = {
            let mut state = self.queue.state.lock().unwrap();
            state.closed = true;
            std::mem::take(&mut state.threads)
        };
        self.queue.ready.notify_all();
        for worker in handles {
            worker.join().expect("ECS worker exited unexpectedly");
        }
    }
}

/// Minimum row count per scheduled row worker.
pub(in crate::world) const ROWS_PER_WORKER: usize = 65_536;

/// The part of the frame's worker budget available to a batch or query.
#[derive(Clone, Copy)]
pub(in crate::world) struct Workers<'a> {
    /// Includes the caller.
    pub(in crate::world) limit: usize,
    /// Maximum useful threads in this frame, including the caller.
    capacity: usize,
    /// Allocated only when a batch or row traversal actually splits.
    pool: &'a OnceLock<Pool>,
}

impl<'a> Workers<'a> {
    /// Even an unlimited caller cannot use more workers than its systems and rows admit.
    pub(super) fn frame(
        pool: &'a mut OnceLock<Pool>,
        limit: usize,
        systems: usize,
        rows: usize,
    ) -> Self {
        let capacity = limit.min(
            systems
                .max(1)
                .saturating_mul(rows.div_ceil(ROWS_PER_WORKER).max(1)),
        );
        Self {
            limit: capacity,
            capacity,
            pool,
        }
    }

    /// Lend a subset to a system or one side of a recursive row split.
    pub(in crate::world) fn share(self, limit: usize) -> Self {
        debug_assert!(limit <= self.limit);
        Self { limit, ..self }
    }

    /// Split only within the admitted budget, so nested joins always have a worker available.
    pub(in crate::world) fn join(self, caller: impl FnOnce(), worker: impl FnOnce() + Send) {
        debug_assert!(self.limit > 1);
        self.pool
            .get_or_init(Pool::default)
            .join(self.capacity - 1, caller, worker);
    }

    /// Run each nonempty group once. The caller retains the first, reservation-ordered group.
    pub(super) fn groups<T: Send>(self, jobs: &mut [T], run: &(impl Fn(&mut T) + Sync)) {
        if jobs.len() <= 1 {
            jobs.iter_mut().for_each(run);
            return;
        }
        let (left, right) = jobs.split_at_mut(jobs.len() / 2);
        self.join(|| self.groups(left, run), || self.groups(right, run));
    }
}
