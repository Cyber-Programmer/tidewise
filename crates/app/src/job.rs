//! One helper run as the screens follow it (WBS 6.4b, shared with 6.5): the ticket that starts it, what it has said so
//! far, and why it did not end well. No Slint, no threads.

use crate::helper_request::{HelperRequest, RequestError};
use crate::helper_run::JobEnd;
use crate::live::Live;
use tidewise_helper_protocol::{
    Event, Freed, Notice, Phase as Stage, Progress, SkippedFolder, Step,
};

/// One helper run to start: the number says which job events belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobTicket {
    pub number: u64,
    pub request: HelperRequest,
}

/// The running helper job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub number: u64,
    /// The furthest the helper has said it is: never an earlier phase or a lower count than before.
    pub progress: Option<Progress>,
    pub notices: Vec<Notice>,
    pub live: Live,
    /// What a clean or a trim has reported so far (decision 0022).
    pub freed: Option<Freed>,
    pub removed_files: Vec<String>,
    pub skipped_folders: Vec<SkippedFolder>,
}

impl Job {
    pub fn new(number: u64) -> Self {
        Self {
            number,
            progress: None,
            notices: Vec::new(),
            live: Live::default(),
            freed: None,
            removed_files: Vec::new(),
            skipped_folders: Vec::new(),
        }
    }

    /// A job found already running (WBS 6.25b): its password was given before this app started.
    pub fn watched(number: u64) -> Self {
        let mut job = Self::new(number);
        job.live.mark_heard();
        job
    }

    /// One event of the run. The result comes through the end of the run, not here.
    pub fn event(&mut self, event: Event) {
        self.live.event(&event);
        match event {
            Event::Progress(progress) => self.advance(progress),
            Event::Notice(notice) => self.notices.push(notice),
            Event::Freed(freed) => self.freed = Some(freed),
            Event::RemovedFiles(removed) => self.removed_files.extend(removed.names),
            Event::FolderSkipped(folder) => self.skipped_folders.push(folder),
            // Kept by `live`.
            Event::Step(_) | Event::Activity(_) | Event::Output(_) => {}
            Event::Finished(_) => {}
        }
    }
}

/// What closing the window does to a running clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closing {
    /// Only the helper is at work: it carries on.
    Helper,
    /// The app is deleting, or still has the caches to delete after the helper.
    Own,
}

/// What to ask before closing the window, naming the running job. `None`: nothing is running, close at once.
pub fn close_warning(
    installing: bool,
    updating: bool,
    removing: bool,
    cleaning: Option<Closing>,
) -> Option<&'static str> {
    if cleaning == Some(Closing::Own) {
        Some(
            "Cleaning stops partway if you close Tidewise now, and what isn't removed yet stays. Keep it open until \
             it's done.",
        )
    } else if cleaning == Some(Closing::Helper) {
        Some(
            "The clean-up keeps running if you close Tidewise. Keep it open until it's done. If you close it, open \
             Tidewise again to see the progress.",
        )
    } else if removing {
        Some(
            "The removal keeps running if you close Tidewise. Keep it open until it's done. If you close it, open \
             Tidewise again to see the progress.",
        )
    } else if updating {
        Some(
            "The update keeps running if you close Tidewise. Keep it open until it's done. If you close it, open \
             Tidewise again to see the progress.",
        )
    } else if installing {
        Some(
            "The install keeps running if you close Tidewise. Keep it open until it's done. If you close it, open \
             Tidewise again to see the progress.",
        )
    } else {
        None
    }
}

pub const KEEP_OPEN: &str = "Keep open";
pub const CLOSE_ANYWAY: &str = "Close anyway";

/// How long the job has been running, shown under the bar so a quiet phase does not look stuck.
pub fn elapsed_text(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes) {
        (0, 0) => format!("Running for {seconds} s"),
        (0, _) => format!("Running for {minutes} min {seconds} s"),
        _ => format!("Running for {hours} h {minutes} min"),
    }
}

impl Job {
    /// Forward only, so that the stage and its bar never go back (WBS 6.17).
    fn advance(&mut self, new: Progress) {
        match &mut self.progress {
            Some(now) if rank(new.phase) < rank(now.phase) => {}
            // The same phase: only the count moves, and it keeps the total it started with.
            Some(now) if new.phase == now.phase => now.current = now.current.max(new.current),
            _ => self.progress = Some(new),
        }
    }

    /// The install stage's own 0 to 100: only finished packages count, so on package n of N it is (n-1)/N and never
    /// full while pacman is still installing. `None` (the bar moves) before pacman names a package, with a single
    /// package, and in other stages: pacman prints nothing countable there (its output is not a terminal).
    pub fn install_percent(&self) -> Option<u8> {
        let progress = self.progress?;
        if progress.phase != Stage::Installing || progress.current == 0 || progress.total <= 1 {
            return None;
        }
        let total = u64::from(progress.total);
        let finished = u64::from(progress.current.min(progress.total) - 1);
        u8::try_from(finished * 100 / total).ok()
    }
}

fn rank(phase: Stage) -> u8 {
    match phase {
        Stage::Checking => 0,
        Stage::Downloading => 1,
        Stage::Installing => 2,
        Stage::Hooks => 3,
    }
}

/// Why a job did not end well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobFailure {
    /// No request was made: a bug.
    NotSent(RequestError),
    /// The helper run ended without success. The notices it sent first are kept: they may say what did change, and
    /// `step` is the last part of the work it said it was starting.
    Ended {
        end: JobEnd,
        notices: Vec<Notice>,
        step: Option<Step>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_during_a_clean_says_whether_it_stops() {
        assert_eq!(
            close_warning(false, false, false, Some(Closing::Helper)),
            Some(
                "The clean-up keeps running if you close Tidewise. Keep it open until it's done. If you close it, \
                 open Tidewise again to see the progress."
            )
        );
        assert_eq!(
            close_warning(false, false, false, Some(Closing::Own)),
            Some(
                "Cleaning stops partway if you close Tidewise now, and what isn't removed yet stays. Keep it open \
                 until it's done."
            )
        );
    }

    #[test]
    fn the_close_dialog_names_the_running_job() {
        let update = "The update keeps running if you close Tidewise. Keep it open until it's done. If you close \
                      it, open Tidewise again to see the progress.";
        assert_eq!(
            close_warning(true, false, false, None),
            Some(
                "The install keeps running if you close Tidewise. Keep it open until it's done. If you close it, \
                 open Tidewise again to see the progress."
            )
        );
        assert_eq!(close_warning(false, true, false, None), Some(update));
        // Both at once (a second job only waits for the first's lock): the update is the larger one.
        assert_eq!(close_warning(true, true, false, None), Some(update));
        assert_eq!(close_warning(false, false, false, None), None);
        let removal = "The removal keeps running if you close Tidewise. Keep it open until it's done. If you close \
                       it, open Tidewise again to see the progress.";
        assert_eq!(close_warning(false, false, true, None), Some(removal));
        // A running removal is never called an install or an update.
        assert_eq!(close_warning(true, false, true, None), Some(removal));
        assert_eq!(close_warning(false, true, true, None), Some(removal));
        assert_eq!((KEEP_OPEN, CLOSE_ANYWAY), ("Keep open", "Close anyway"));
    }

    #[test]
    fn what_a_clean_reports_is_kept_while_it_runs() {
        use tidewise_helper_protocol::{FolderProblem, RemovedFiles};

        let mut job = Job::new(1);
        let skipped = SkippedFolder {
            path: "/var/cache/other".to_string(),
            reason: FolderProblem::Linked,
        };
        job.event(Event::FolderSkipped(skipped.clone()));
        for names in [["a-1-1-any.pkg.tar.zst"], ["b-1-1-any.pkg.tar.zst"]] {
            let names = names.map(String::from).into();
            job.event(Event::RemovedFiles(RemovedFiles { names }));
        }
        let freed = Freed {
            files: 2,
            bytes: 8192,
            linked_files: 0,
        };
        job.event(Event::Freed(freed));
        assert_eq!(job.skipped_folders, [skipped]);
        assert_eq!(
            job.removed_files,
            ["a-1-1-any.pkg.tar.zst", "b-1-1-any.pkg.tar.zst"]
        );
        assert_eq!(job.freed, Some(freed));
    }

    #[test]
    fn the_elapsed_time_is_said_in_plain_units() {
        for (seconds, words) in [
            (0, "Running for 0 s"),
            (59, "Running for 59 s"),
            (60, "Running for 1 min 0 s"),
            (754, "Running for 12 min 34 s"),
            (3600, "Running for 1 h 0 min"),
            (7384, "Running for 2 h 3 min"),
        ] {
            assert_eq!(elapsed_text(seconds), words);
        }
    }
}
