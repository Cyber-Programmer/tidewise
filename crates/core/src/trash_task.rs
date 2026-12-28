//! A step of Move to Trash on a thread of its own, with Stop and a heartbeat (WBS 9.6). The screen never waits on it:
//! a drive that stops answering shows as a heartbeat that stands still.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;

/// A running step.
pub struct Task<T> {
    worker: Option<JoinHandle<T>>,
    stop: Arc<AtomicBool>,
    beats: Arc<AtomicU64>,
}

impl<T: Send + 'static> Task<T> {
    /// Runs `work` with the Stop flag and the heartbeat.
    pub(crate) fn start(
        name: &str,
        work: impl FnOnce(&AtomicBool, &AtomicU64) -> T + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let beats = Arc::new(AtomicU64::new(0));
        let (worker_stop, worker_beats) = (Arc::clone(&stop), Arc::clone(&beats));
        let worker = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || work(&worker_stop, &worker_beats))
            .ok();
        Self {
            worker,
            stop,
            beats,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// How many steps were taken: it stands still while the drive does not answer.
    pub fn beats(&self) -> u64 {
        self.beats.load(Ordering::Relaxed)
    }

    /// Whether the thread was started: `finish` gives `None` both when it was not and when it ended badly.
    pub fn started(&self) -> bool {
        self.worker.is_some()
    }

    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the step. `None` if it could not run or ended badly.
    pub fn finish(mut self) -> Option<T> {
        self.worker.take()?.join().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_whose_thread_ran_says_it_started() {
        let task = Task::start("test-started", |_, _| 7_u8);
        assert!(task.started());
        assert_eq!(task.finish(), Some(7));
    }
}
