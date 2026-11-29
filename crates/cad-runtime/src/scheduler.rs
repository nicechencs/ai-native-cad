//! Process-wide scheduling for synchronous CAD compute batches.

use std::cell::Cell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::thread;

use crate::CancelToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Interactive,
    Background,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchedulerStats {
    pub interactive_completed: u64,
    pub background_completed: u64,
    pub cancelled: u64,
    pub active_workers: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobError {
    Cancelled,
    Panicked,
    NestedBatch,
}

type Task = Box<dyn FnOnce(&Shared, Priority) + Send>;

#[derive(Default)]
struct State {
    interactive: VecDeque<Task>,
    background: VecDeque<Task>,
    stats: SchedulerStats,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}

thread_local! {
    static IS_WORKER: Cell<bool> = const { Cell::new(false) };
}

pub struct ComputeScheduler {
    shared: Arc<Shared>,
}

impl ComputeScheduler {
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<ComputeScheduler> = OnceLock::new();
        GLOBAL.get_or_init(|| {
            let shared = Arc::new(Shared::default());
            let cpus = thread::available_parallelism().map_or(2, usize::from);
            let background_workers = cpus.saturating_sub(1).clamp(1, 2);
            for index in 0..=background_workers {
                let shared = Arc::clone(&shared);
                thread::Builder::new()
                    .name(format!("cad-compute-{index}"))
                    .spawn(move || worker(&shared, index == 0))
                    .expect("start CAD compute worker");
            }
            Self { shared }
        })
    }

    pub fn stats(&self) -> SchedulerStats {
        self.shared.state.lock().unwrap().stats
    }

    /// Wait for results in input order. Cancellation is checked immediately
    /// before invoking each job. Running jobs may poll the same token themselves.
    /// Jobs must submit synchronous batches from outside the worker pool.
    pub fn execute_batch<F, T>(
        &self,
        priority: Priority,
        cancel: Option<&CancelToken>,
        jobs: Vec<F>,
    ) -> Vec<Result<T, JobError>>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        if IS_WORKER.get() {
            return jobs
                .into_iter()
                .map(|_| Err(JobError::NestedBatch))
                .collect();
        }
        let count = jobs.len();
        let (sender, receiver) = mpsc::channel();
        let mut state = self.shared.state.lock().unwrap();
        let queue = match priority {
            Priority::Interactive => &mut state.interactive,
            Priority::Background => &mut state.background,
        };
        for (index, job) in jobs.into_iter().enumerate() {
            let sender = sender.clone();
            let cancel = cancel.cloned();
            queue.push_back(Box::new(move |shared, priority| {
                let result = if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                    shared.state.lock().unwrap().stats.cancelled += 1;
                    Err(JobError::Cancelled)
                } else {
                    shared.state.lock().unwrap().stats.active_workers += 1;
                    let result =
                        catch_unwind(AssertUnwindSafe(job)).map_err(|_| JobError::Panicked);
                    let mut state = shared.state.lock().unwrap();
                    state.stats.active_workers -= 1;
                    if result.is_ok() {
                        match priority {
                            Priority::Interactive => state.stats.interactive_completed += 1,
                            Priority::Background => state.stats.background_completed += 1,
                        }
                    }
                    result
                };
                let _ = sender.send((index, result));
            }));
        }
        drop(state);
        drop(sender);
        self.shared.ready.notify_all();
        let mut results: Vec<_> = (0..count).map(|_| Err(JobError::Panicked)).collect();
        for (index, result) in receiver {
            results[index] = result;
        }
        results
    }
}

fn worker(shared: &Shared, interactive_only: bool) {
    IS_WORKER.set(true);
    loop {
        let mut state = shared.state.lock().unwrap();
        let (task, priority) = loop {
            if let Some(task) = state.interactive.pop_front() {
                break (task, Priority::Interactive);
            }
            if !interactive_only && let Some(task) = state.background.pop_front() {
                break (task, Priority::Background);
            }
            state = shared.ready.wait(state).unwrap();
        };
        drop(state);
        task(shared, priority);
    }
}
