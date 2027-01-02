use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

struct RpcPoolState {
    queue: VecDeque<Box<dyn FnOnce() + Send>>,
    workers: usize,
    idle: usize,
    closed: bool,
}

pub(super) struct BoundedRpcPool {
    name: &'static str,
    max_workers: usize,
    state: Arc<(Mutex<RpcPoolState>, Condvar)>,
}

impl BoundedRpcPool {
    pub(super) fn new(name: &'static str, max_workers: usize) -> Arc<Self> {
        Arc::new(Self {
            name,
            max_workers: max_workers.max(1),
            state: Arc::new((
                Mutex::new(RpcPoolState {
                    queue: VecDeque::new(),
                    workers: 0,
                    idle: 0,
                    closed: false,
                }),
                Condvar::new(),
            )),
        })
    }

    pub(super) fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let spawn_worker = {
            let mut state = self.state.0.lock().unwrap();
            if state.closed {
                return;
            }
            state.queue.push_back(Box::new(job));
            if state.idle > 0 {
                self.state.1.notify_one();
                false
            } else if state.workers < self.max_workers {
                state.workers += 1;
                true
            } else {
                self.state.1.notify_one();
                false
            }
        };
        if spawn_worker {
            let shared = Arc::clone(&self.state);
            let name = self.name;
            let spawned = thread::Builder::new()
                .name(name.into())
                .spawn(move || loop {
                    let job = {
                        let mut state = shared.0.lock().unwrap();
                        loop {
                            if let Some(job) = state.queue.pop_front() {
                                break Some(job);
                            }
                            if state.closed {
                                state.workers -= 1;
                                break None;
                            }
                            state.idle += 1;
                            let (next, wait) = shared
                                .1
                                .wait_timeout(state, Duration::from_secs(5))
                                .unwrap();
                            state = next;
                            state.idle -= 1;
                            if let Some(job) = state.queue.pop_front() {
                                break Some(job);
                            }
                            if state.closed || wait.timed_out() {
                                state.workers -= 1;
                                break None;
                            }
                        }
                    };
                    let Some(job) = job else { return };
                    job();
                });
            if spawned.is_err() {
                let mut state = self.state.0.lock().unwrap();
                state.workers = state.workers.saturating_sub(1);
            }
        }
    }
}

impl Drop for BoundedRpcPool {
    fn drop(&mut self) {
        let queued = {
            let mut state = self.state.0.lock().unwrap();
            state.closed = true;
            let queued = std::mem::take(&mut state.queue);
            self.state.1.notify_all();
            queued
        };
        drop(queued);
    }
}
