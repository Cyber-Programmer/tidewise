//! Glue only (WBS 6.5, 6.17): once a second while a helper job runs, says how many seconds it has taken, so a phase
//! without a percentage does not look stuck. The words are `tidewise_app::job::elapsed_text`.

use std::time::{Duration, Instant, SystemTime};

use slint::{Timer, TimerMode};

/// Seconds since 1970, as the helper's status counts them.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[derive(Default)]
pub struct JobClock {
    timer: Timer,
}

impl JobClock {
    pub fn running(&self) -> bool {
        self.timer.running()
    }

    /// Starts counting. `tick` is called every second from now, never from inside this call.
    pub fn start(&self, tick: impl Fn(u64) + 'static) {
        let started = Instant::now();
        self.timer
            .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                tick(started.elapsed().as_secs());
            });
    }

    pub fn stop(&self) {
        self.timer.stop();
    }
}
