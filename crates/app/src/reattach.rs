//! What a reopened Tidewise shows about a job it did not see start (WBS 6.25b, decision 0013). Pure: no files, no
//! clock of its own, no Slint. What it is given was read by `job_look`.
//!
//! The status file is only advice. It is believed when the job lock is free, or when its `helper_pid` is the lock's
//! holder; and for another user's job nothing in it is used (the answers for those carry no data at all).

use tidewise_helper_protocol::{Action, Event, JobStatus, Progress, Step, TransactionItem};
use tidewise_pacman::{PackageRef, PlanItem, Role};

/// What `/proc/locks` says about the helper's job lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    Free,
    /// By this process.
    Held(u32),
    /// `/proc/locks` could not be read, or is over its cap.
    Unknown,
}

/// What one look found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub lock: Lock,
    /// pacman's `db.lck` exists. It is never opened.
    pub db_lock: bool,
    /// `None`: no status file, an empty one, or one that was refused.
    pub status: Option<JobStatus>,
}

/// What to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Nothing to say: the normal start.
    Normal,
    /// The lock's state is not known. At start as `Normal`; a watched job is kept on screen.
    LockUnknown,
    /// This user's job is running.
    Watch(Box<JobStatus>),
    /// Another user's job is running.
    OtherUser,
    /// The lock is held and there is no status for its holder yet.
    Starting,
    /// `Starting` for too long: no more automatic looks.
    HeldWithoutStatus,
    /// The lock is free, this user's job has no result, and pacman's lock is still there.
    StoppedReporting,
    /// pacman's lock is there and it is not Tidewise's job.
    OtherProgram,
    /// This user's job ended while it was not watched.
    Ended(Box<JobStatus>),
    /// As `Ended`, with no result: how it ended is not known.
    Unknown(Box<JobStatus>),
}

/// Why nothing can be done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    OtherProgram,
    OtherUser,
    Starting,
    HeldWithoutStatus,
    StoppedReporting,
}

impl Answer {
    /// The busy card this answer is, if it is one.
    pub fn busy(&self) -> Option<Busy> {
        match self {
            Self::OtherProgram => Some(Busy::OtherProgram),
            Self::OtherUser => Some(Busy::OtherUser),
            Self::Starting => Some(Busy::Starting),
            Self::HeldWithoutStatus => Some(Busy::HeldWithoutStatus),
            Self::StoppedReporting => Some(Busy::StoppedReporting),
            _ => None,
        }
    }
}

/// The longest shown key read: a boot id and two numbers fit in a third of it.
pub const MAX_KEY_BYTES: usize = 256;

/// The ended job that has been shown: which boot, which helper, when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownKey {
    pub boot_id: String,
    pub helper_pid: u32,
    pub started_at: u64,
}

impl ShownKey {
    pub fn of(boot_id: &str, status: &JobStatus) -> Self {
        Self {
            boot_id: boot_id.to_string(),
            helper_pid: status.helper_pid,
            started_at: status.started_at,
        }
    }

    /// One line.
    pub fn to_text(&self) -> String {
        format!("{} {} {}\n", self.boot_id, self.helper_pid, self.started_at)
    }

    /// The reverse of `to_text`. Anything else is `None`: the job then counts as not shown.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_KEY_BYTES {
            return None;
        }
        let mut parts = text.strip_suffix('\n')?.split(' ');
        let boot_id = parts.next()?;
        let helper_pid = parts.next()?.parse().ok()?;
        let started_at = parts.next()?.parse().ok()?;
        let plain =
            !boot_id.is_empty() && boot_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        (plain && parts.next().is_none()).then(|| Self {
            boot_id: boot_id.to_string(),
            helper_pid,
            started_at,
        })
    }
}

/// The decision table. `me` is the user this process runs as.
pub fn decide(seen: Seen, me: u32, boot_id: &str, shown: Option<&ShownKey>) -> Answer {
    let Seen {
        lock,
        db_lock,
        status,
    } = seen;
    match lock {
        Lock::Unknown => Answer::LockUnknown,
        // Held: the file counts only if the holder wrote it. Before its first write it is still the earlier job's.
        Lock::Held(holder) => match status.filter(|status| status.helper_pid == holder) {
            Some(status) if status.caller_uid == Some(me) => Answer::Watch(Box::new(status)),
            Some(_) => Answer::OtherUser,
            None => Answer::Starting,
        },
        Lock::Free => {
            let mine = status.filter(|status| status.caller_uid == Some(me));
            match mine {
                Some(status) if db_lock && status.outcome.is_none() => Answer::StoppedReporting,
                _ if db_lock => Answer::OtherProgram,
                Some(status) if shown != Some(&ShownKey::of(boot_id, &status)) => {
                    let status = Box::new(status);
                    if status.outcome.is_some() {
                        Answer::Ended(status)
                    } else {
                        Answer::Unknown(status)
                    }
                }
                _ => Answer::Normal,
            }
        }
    }
}

/// Seconds a held lock may stay without a status before the app stops calling it "starting".
pub const STARTING_LIMIT: u64 = 15;

/// How long the answers have been `Starting` without a break.
#[derive(Debug, Clone, Default)]
pub struct StartingClock {
    since: Option<u64>,
}

impl StartingClock {
    /// `now` is in seconds, from any fixed point.
    pub fn apply(&mut self, answer: Answer, now: u64) -> Answer {
        if answer != Answer::Starting {
            self.since = None;
            return answer;
        }
        let since = *self.since.get_or_insert(now);
        if now.saturating_sub(since) < STARTING_LIMIT {
            return answer;
        }
        // The next look after this one (the user's "Check again") starts counting anew.
        self.since = None;
        Answer::HeldWithoutStatus
    }
}

/// Turns each new reading of a running job's status into the events not yet given to its `Job`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Watcher {
    last_line: u64,
    notices: usize,
    progress: Option<Progress>,
    step: Option<Step>,
}

impl Watcher {
    pub fn feed(&mut self, status: &JobStatus) -> Vec<Event> {
        let mut events = Vec::new();
        // Only on a change: an event is news to `Live`, and the same figure every second is not.
        if let Some(progress) = status.progress.filter(|new| self.progress != Some(*new)) {
            self.progress = Some(progress);
            events.push(Event::Progress(progress));
        }
        if let Some(step) = status.step.filter(|new| self.step != Some(*new)) {
            self.step = Some(step);
            events.push(Event::Step(step));
        }
        // Every time: `Live` measures the speed from the readings, and knows a repeated one is not news.
        events.extend(status.activity.clone().map(Event::Activity));
        events.extend(
            status
                .notices
                .iter()
                .skip(self.notices)
                .map(|notice| Event::Notice(*notice)),
        );
        self.notices = self.notices.max(status.notices.len());
        for line in &status.lines {
            if line.number > self.last_line {
                self.last_line = line.number;
                events.push(Event::Output(line.text.clone()));
            }
        }
        events
    }
}

/// The confirmed list of a job, as the running card needs it. Sizes are not in the status, so they are 0.
pub fn items_of(action: &Action) -> Vec<PlanItem> {
    transaction_of(action)
        .iter()
        .map(|item| PlanItem {
            package: PackageRef {
                repo: item.repo.clone(),
                name: item.name.clone(),
            },
            version: item.version.clone(),
            role: Role::Dependency,
            installed_version: None,
            download_size: 0,
            installed_size: 0,
            installed_size_text: String::new(),
            current_size: None,
        })
        .collect()
}

pub fn transaction_of(action: &Action) -> &[TransactionItem] {
    match action {
        Action::Install(install) | Action::UpdateSystemAndInstall(install) => &install.transaction,
        Action::UpdateSystem(update) => &update.transaction,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_helper_protocol::{
        Activity, ErrorKind, Notice, Outcome, OutputLine, Phase, Progress, StatusLine, Step,
        parse_status,
    };

    const RUNNING: &str = include_str!("../../../tests/fixtures/helper-status/running.json");
    /// The fixture's helper and caller.
    const HELPER: u32 = 4321;
    const ME: u32 = 1000;
    const BOOT: &str = "0b9f4c1e-7c55-4f0e-9a0e-2f1d3c4b5a69";

    fn running() -> JobStatus {
        parse_status(RUNNING.as_bytes()).unwrap()
    }

    fn ended(outcome: Outcome) -> JobStatus {
        let mut status = running();
        status.finished_at = Some(status.started_at + 60);
        status.outcome = Some(outcome);
        status
    }

    fn seen(lock: Lock, db_lock: bool, status: Option<JobStatus>) -> Seen {
        Seen {
            lock,
            db_lock,
            status,
        }
    }

    fn answer(lock: Lock, db_lock: bool, status: Option<JobStatus>) -> Answer {
        decide(seen(lock, db_lock, status), ME, BOOT, None)
    }

    #[test]
    fn my_running_job_is_watched() {
        for db_lock in [false, true] {
            assert_eq!(
                answer(Lock::Held(HELPER), db_lock, Some(running())),
                Answer::Watch(Box::new(running()))
            );
        }
    }

    #[test]
    fn another_users_job_gives_an_answer_with_nothing_from_the_file() {
        for caller in [Some(ME + 1), Some(0), None] {
            let mut status = running();
            status.caller_uid = caller;
            // `OtherUser` has no fields: no name, package or line can come with it.
            assert_eq!(
                answer(Lock::Held(HELPER), true, Some(status.clone())),
                Answer::OtherUser,
                "{caller:?}"
            );
            // Nor once it is over: another user's result is nothing to this one.
            status.outcome = Some(Outcome::Ok);
            assert_eq!(
                answer(Lock::Free, false, Some(status.clone())),
                Answer::Normal
            );
            assert_eq!(answer(Lock::Free, true, Some(status)), Answer::OtherProgram);
        }
    }

    #[test]
    fn a_held_lock_with_no_status_of_its_holder_is_starting() {
        // No file or an empty one, and an earlier job's status (even one with a result).
        for status in [None, Some(running()), Some(ended(Outcome::Ok))] {
            assert_eq!(
                answer(Lock::Held(HELPER + 1), true, status),
                Answer::Starting
            );
        }
        assert_eq!(answer(Lock::Held(HELPER), false, None), Answer::Starting);
    }

    #[test]
    fn a_free_lock_with_pacmans_lock_is_another_program() {
        assert_eq!(answer(Lock::Free, true, None), Answer::OtherProgram);
        assert_eq!(
            answer(Lock::Free, true, Some(ended(Outcome::Ok))),
            Answer::OtherProgram
        );
    }

    #[test]
    fn my_job_without_a_result_while_pacmans_lock_is_there_stopped_reporting() {
        // The helper may have been killed while pacman goes on (review 6.25a R-01, R-03). Never "another program".
        assert_eq!(
            answer(Lock::Free, true, Some(running())),
            Answer::StoppedReporting
        );
        let shown = ShownKey::of(BOOT, &running());
        assert_eq!(
            decide(
                seen(Lock::Free, true, Some(running())),
                ME,
                BOOT,
                Some(&shown)
            ),
            Answer::StoppedReporting
        );
    }

    #[test]
    fn my_ended_job_is_shown_until_it_has_been_shown() {
        for outcome in [Outcome::Ok, Outcome::Error(ErrorKind::TransactionChanged)] {
            let status = ended(outcome);
            let key = ShownKey::of(BOOT, &status);
            assert_eq!(
                answer(Lock::Free, false, Some(status.clone())),
                Answer::Ended(Box::new(status.clone()))
            );
            assert_eq!(
                decide(seen(Lock::Free, false, Some(status)), ME, BOOT, Some(&key)),
                Answer::Normal
            );
        }
    }

    #[test]
    fn a_key_of_another_boot_helper_or_start_does_not_count() {
        let status = ended(Outcome::Ok);
        let key = ShownKey::of(BOOT, &status);
        let others = [
            ShownKey {
                boot_id: "another".to_string(),
                ..key.clone()
            },
            ShownKey {
                helper_pid: key.helper_pid + 1,
                ..key.clone()
            },
            ShownKey {
                started_at: key.started_at + 1,
                ..key.clone()
            },
        ];
        for other in others {
            assert_eq!(
                decide(
                    seen(Lock::Free, false, Some(status.clone())),
                    ME,
                    BOOT,
                    Some(&other)
                ),
                Answer::Ended(Box::new(status.clone())),
                "{other:?}"
            );
        }
    }

    #[test]
    fn my_job_without_a_result_is_unknown_not_stopped() {
        assert_eq!(
            answer(Lock::Free, false, Some(running())),
            Answer::Unknown(Box::new(running()))
        );
        let key = ShownKey::of(BOOT, &running());
        assert_eq!(
            decide(
                seen(Lock::Free, false, Some(running())),
                ME,
                BOOT,
                Some(&key)
            ),
            Answer::Normal
        );
    }

    #[test]
    fn nothing_held_and_nothing_recorded_is_a_normal_start() {
        assert_eq!(answer(Lock::Free, false, None), Answer::Normal);
    }

    #[test]
    fn an_unknown_lock_state_says_nothing_whatever_else_is_there() {
        for db_lock in [false, true] {
            for status in [None, Some(running()), Some(ended(Outcome::Ok))] {
                assert_eq!(answer(Lock::Unknown, db_lock, status), Answer::LockUnknown);
            }
        }
    }

    #[test]
    fn starting_ends_after_15_seconds() {
        let mut clock = StartingClock::default();
        assert_eq!(clock.apply(Answer::Starting, 100), Answer::Starting);
        assert_eq!(clock.apply(Answer::Starting, 114), Answer::Starting);
        assert_eq!(
            clock.apply(Answer::Starting, 115),
            Answer::HeldWithoutStatus
        );
    }

    #[test]
    fn the_15_seconds_start_again_after_any_other_answer() {
        let mut clock = StartingClock::default();
        assert_eq!(clock.apply(Answer::Starting, 0), Answer::Starting);
        assert_eq!(clock.apply(Answer::OtherUser, 10), Answer::OtherUser);
        assert_eq!(clock.apply(Answer::Starting, 20), Answer::Starting);
        assert_eq!(clock.apply(Answer::Starting, 34), Answer::Starting);
        assert_eq!(clock.apply(Answer::Starting, 35), Answer::HeldWithoutStatus);
        // "Check again" after that gives it another 15 seconds.
        assert_eq!(clock.apply(Answer::Starting, 40), Answer::Starting);
    }

    fn lines_of(events: &[Event]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Output(line) => Some(line.as_str()),
                _ => None,
            })
            .collect()
    }

    fn with_line(status: &mut JobStatus, number: u64, text: &str) {
        status.lines.push(StatusLine {
            number,
            text: OutputLine::from_raw(text),
        });
    }

    #[test]
    fn the_first_reading_gives_everything_and_the_next_only_new_lines() {
        let mut watcher = Watcher::default();
        let mut status = running();
        let first = watcher.feed(&status);
        assert_eq!(lines_of(&first), ["upgrading glibc...", "upgrading zsh..."]);
        assert!(first.contains(&Event::Progress(status.progress.unwrap())));
        assert!(first.contains(&Event::Step(status.step.unwrap())));

        // The same file again: nothing is new, so "last activity" is not reset.
        assert_eq!(watcher.feed(&status), []);

        // A line that fell off the front does not make the others new; a higher number is new.
        status.lines.remove(0);
        with_line(&mut status, 3, "post-transaction hooks...");
        let next = watcher.feed(&status);
        assert_eq!(lines_of(&next), ["post-transaction hooks..."]);
        assert_eq!(next.len(), 1);
    }

    #[test]
    fn changed_figures_are_given_once_and_download_readings_every_time() {
        let mut watcher = Watcher::default();
        let mut status = running();
        watcher.feed(&status);
        let progress = Progress {
            phase: Phase::Hooks,
            current: 0,
            total: 2,
        };
        status.progress = Some(progress);
        status.step = Some(Step::VerifyingDownloads);
        assert_eq!(
            watcher.feed(&status),
            [
                Event::Progress(progress),
                Event::Step(Step::VerifyingDownloads)
            ]
        );
        // A reading of the download is repeated: `Live` measures the speed from them and knows a repeat is not news.
        let activity = Activity::Packages {
            bytes: 5,
            files_done: 0,
            current: Some(1),
        };
        status.activity = Some(activity.clone());
        assert_eq!(watcher.feed(&status), [Event::Activity(activity.clone())]);
        assert_eq!(watcher.feed(&status), [Event::Activity(activity)]);
    }

    #[test]
    fn each_notice_is_given_once() {
        let mut watcher = Watcher::default();
        let mut status = running();
        status.lines.clear();
        status.progress = None;
        status.step = None;
        status.notices = vec![Notice::AuditEntryNotWritten];
        assert_eq!(
            watcher.feed(&status),
            [Event::Notice(Notice::AuditEntryNotWritten)]
        );
        assert_eq!(watcher.feed(&status), []);
    }

    #[test]
    fn the_confirmed_list_comes_from_the_action_without_sizes() {
        let items = items_of(&running().action);
        let names: Vec<_> = items
            .iter()
            .map(|item| {
                (
                    item.package.repo.as_str(),
                    item.package.name.as_str(),
                    item.version.as_str(),
                    item.download_size,
                )
            })
            .collect();
        assert_eq!(
            names,
            [("core", "glibc", "2.42-2", 0), ("extra", "zsh", "5.9-5", 0)]
        );
    }

    #[test]
    fn the_key_is_one_line_and_reads_back() {
        let key = ShownKey::of(BOOT, &running());
        assert_eq!(key.to_text(), format!("{BOOT} 4321 1796054580\n"));
        assert_eq!(ShownKey::parse(&key.to_text()), Some(key));
    }

    #[test]
    fn anything_but_that_line_is_no_key() {
        let long = "a".repeat(300);
        for text in [
            "",
            "\n",
            "boot 4321 5\n",
            "0b9f 4321\n",
            "0b9f 4321 5 6\n",
            "0b9f -1 5\n",
            "0b9f 4321 5\n0b9f 4321 5\n",
            "0b9f 4321 5x\n",
            &format!("{long} 4321 5\n"),
        ] {
            assert_eq!(ShownKey::parse(text), None, "{text:?}");
        }
    }
}
