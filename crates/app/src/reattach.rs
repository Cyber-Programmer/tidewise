//! What a reopened Tidewise shows about a job it did not see start (WBS 6.25b, decision 0013). Pure: no files, no
//! clock of its own, no Slint. What it is given was read by `job_look`.
//!
//! The status file is only advice. It is believed when the job lock is free, or when its `helper_pid` is the lock's
//! holder; and for another user's job nothing in it is used (the answers for those carry no data at all).

use tidewise_helper_protocol::{
    Action, Event, Freed, JobStatus, Notice, Outcome, Progress, SkippedFolder, Step,
    TransactionItem,
};
use tidewise_pacman::{PackageRef, PlanItem, Role};

use crate::job::Job;

/// What `/proc/locks` says about the helper's job lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    Free,
    /// By this process.
    Held(u32),
    /// `/proc/locks` could not be read, or is over its cap.
    Unknown,
}

/// What is known about pacman's `db.lck` (WBS 6.22). The app only looks at it, never opens, changes or removes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LockAge {
    /// Not there.
    #[default]
    Absent,
    /// There, and made before this boot: no process survives a boot, so a program left it behind (a clock that was set
    /// forward after the boot can make a lock of this boot look older, so the words say "almost certainly").
    LeftBehind,
    /// There, and made during this boot, or the boot time is not known: it may be in use.
    MaybeInUse,
}

/// What one look found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub lock: Lock,
    /// pacman's `db.lck` exists. It is never opened.
    pub db_lock: bool,
    /// `db.lck` was made well after the status file was last written (`job_look`): not the job's own lock.
    pub db_lock_newer: bool,
    /// `db.lck` is there and was made before this boot (`job_look`, WBS 6.22).
    pub db_lock_left: bool,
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
    /// The lock is free, this user's job has no result, and pacman's lock is still there. What the job was doing
    /// says which screen the card belongs on.
    StoppedReporting(Box<Action>),
    /// pacman's lock is there and it is not Tidewise's job.
    OtherProgram,
    /// pacman's lock is there and was made before this boot (WBS 6.22).
    LockLeftBehind,
    /// This user's job ended while it was not watched.
    Ended(Box<JobStatus>),
    /// As `Ended`, with no result: how it ended is not known.
    Unknown(Box<JobStatus>),
}

/// Why nothing can be done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    OtherProgram,
    LockLeftBehind,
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
            Self::LockLeftBehind => Some(Busy::LockLeftBehind),
            Self::OtherUser => Some(Busy::OtherUser),
            Self::Starting => Some(Busy::Starting),
            Self::HeldWithoutStatus => Some(Busy::HeldWithoutStatus),
            Self::StoppedReporting(_) => Some(Busy::StoppedReporting),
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
        db_lock_newer,
        db_lock_left,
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
        // A lock made before this boot cannot be a job's own, whatever the status says (WBS 6.22). The status in `/run`
        // is from this boot, so it comes after the lock.
        Lock::Free if db_lock_left => Answer::LockLeftBehind,
        Lock::Free => {
            let mine = status.filter(|status| status.caller_uid == Some(me));
            match mine {
                // Its own lock is about as old as its last status write or older; a newer one was taken since.
                Some(status) if db_lock && !db_lock_newer && status.outcome.is_none() => {
                    Answer::StoppedReporting(Box::new(status.action))
                }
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
        // A removal's lines have no repository; its cards are on Apps (`remove_model`).
        Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_) => &[],
    }
}

/// Which screen a reattached job is shown on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The Apps screen: a removal, a clean of the package cache or a journal trim.
    Apps,
    Updates,
    Install,
    /// The Cleaner.
    Clean,
}

/// Which job: the helper that ran it and when it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobId {
    pub helper_pid: u32,
    pub started_at: u64,
}

/// A job that is running and was found, not started, by this app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watching {
    pub id: JobId,
    pub action: Action,
    pub items: Vec<PlanItem>,
    pub job: Job,
    watcher: Watcher,
}

/// A job found when it was over, or watched until it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Over {
    pub id: JobId,
    pub action: Action,
    pub finished_at: Option<u64>,
    /// `None`: how it ended is not known.
    pub outcome: Option<Outcome>,
    pub notices: Vec<Notice>,
    pub lines: Vec<String>,
    pub details_open: bool,
    /// This app did not see it end.
    pub while_closed: bool,
    /// The last part of the work the helper said it was starting.
    pub step: Option<Step>,
    /// What a clean of the cache freed, when the helper got that far.
    pub freed: Option<Freed>,
    /// The names a clean removed, for the technical details.
    pub removed_files: Vec<String>,
    /// The cache folders a clean left out.
    pub skipped_folders: Vec<SkippedFolder>,
}

/// What a screen shows about a job this app did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reattached {
    Watching(Box<Watching>),
    Over(Box<Over>),
    Busy {
        why: Busy,
        /// The job that was being watched when this card replaced it.
        watched: Option<JobId>,
        /// What this user's own job was doing, for the card that is about it.
        action: Option<Box<Action>>,
    },
}

/// The next card, and the job that now counts as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub now: Option<Reattached>,
    pub mark: Option<ShownKey>,
}

/// The card after `answer`, given the card now.
pub fn next(current: Option<Reattached>, answer: Answer, boot_id: &str) -> Change {
    let busy = answer.busy();
    match answer {
        Answer::LockUnknown => keep(current),
        Answer::Watch(status) => keep(Some(follow(current, &status))),
        Answer::Ended(status) | Answer::Unknown(status) => {
            let mark = Some(ShownKey::of(boot_id, &status));
            let while_closed = !was_watched(current.as_ref(), id_of(&status));
            Change {
                now: Some(Reattached::Over(Box::new(over(&status, while_closed)))),
                mark,
            }
        }
        // Nothing to say any more. A watched job that left nothing behind ended without a known result; a card with a
        // result stays until the user closes it.
        Answer::Normal => match current {
            Some(Reattached::Watching(watching)) => {
                let mark = Some(ShownKey {
                    boot_id: boot_id.to_string(),
                    helper_pid: watching.id.helper_pid,
                    started_at: watching.id.started_at,
                });
                Change {
                    now: Some(Reattached::Over(Box::new(Over::lost(*watching)))),
                    mark,
                }
            }
            Some(over @ Reattached::Over(_)) => keep(Some(over)),
            _ => keep(None),
        },
        other => match busy {
            Some(why) => {
                let watched = match &current {
                    Some(Reattached::Watching(watching)) => Some(watching.id),
                    Some(Reattached::Busy { watched, .. }) => *watched,
                    _ => None,
                };
                keep(Some(Reattached::Busy {
                    why,
                    watched,
                    action: match other {
                        Answer::StoppedReporting(action) => Some(action),
                        _ => None,
                    },
                }))
            }
            None => keep(current),
        },
    }
}

fn keep(now: Option<Reattached>) -> Change {
    Change { now, mark: None }
}

fn id_of(status: &JobStatus) -> JobId {
    JobId {
        helper_pid: status.helper_pid,
        started_at: status.started_at,
    }
}

fn was_watched(current: Option<&Reattached>, id: JobId) -> bool {
    match current {
        Some(Reattached::Watching(watching)) => watching.id == id,
        Some(Reattached::Busy { watched, .. }) => *watched == Some(id),
        _ => false,
    }
}

/// The watched card for a running job: the one already there, fed with what is new, or a fresh one.
fn follow(current: Option<Reattached>, status: &JobStatus) -> Reattached {
    let id = id_of(status);
    let mut watching = match current {
        Some(Reattached::Watching(watching)) if watching.id == id => watching,
        _ => Box::new(Watching {
            id,
            action: status.action.clone(),
            items: items_of(&status.action),
            job: Job::watched(0),
            watcher: Watcher::default(),
        }),
    };
    for event in watching.watcher.feed(status) {
        watching.job.event(event);
    }
    Reattached::Watching(watching)
}

fn over(status: &JobStatus, while_closed: bool) -> Over {
    Over {
        id: id_of(status),
        action: status.action.clone(),
        finished_at: status.finished_at,
        outcome: status.outcome.clone(),
        notices: status.notices.clone(),
        lines: status
            .lines
            .iter()
            .map(|line| line.text.as_str().to_string())
            .collect(),
        details_open: false,
        while_closed,
        step: status.step,
        freed: status.freed,
        removed_files: status.removed_files.clone(),
        skipped_folders: status.skipped_folders.clone(),
    }
}

impl Over {
    /// A watched job whose status went away: only what was seen is known.
    fn lost(watching: Watching) -> Self {
        let step = watching.job.live.step();
        Self {
            id: watching.id,
            action: watching.action,
            finished_at: None,
            outcome: None,
            notices: watching.job.notices,
            lines: Vec::new(),
            details_open: false,
            while_closed: false,
            step,
            freed: None,
            removed_files: Vec::new(),
            skipped_folders: Vec::new(),
        }
    }
}

/// How far the helper's clock and "when this app started the job" may differ.
const CLOCK_SLACK: u64 = 5;

/// The key to mark for a job this app ran itself and saw end. `since` is when it was started here.
pub fn own_job_key(answer: &Answer, since: u64, boot_id: &str) -> Option<ShownKey> {
    match answer {
        Answer::Ended(status) | Answer::Unknown(status)
            if status.started_at.saturating_add(CLOCK_SLACK) >= since =>
        {
            Some(ShownKey::of(boot_id, status))
        }
        _ => None,
    }
}

/// What the card's main button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// "Check again" on a busy card.
    LookAgain,
    /// "OK" and "Done".
    Close,
    /// "Check again" after a watched job failed: a new update check.
    CheckUpdates,
}

impl Reattached {
    pub fn press(&self) -> Press {
        match self {
            Self::Busy { .. } => Press::LookAgain,
            // A removal's card, a clean's and a trim's are only closed: the update check has nothing to do with them.
            Self::Over(over)
                if matches!(
                    over.action,
                    Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_)
                ) =>
            {
                Press::Close
            }
            Self::Over(over) if !over.while_closed && over.outcome != Some(Outcome::Ok) => {
                Press::CheckUpdates
            }
            Self::Over(_) | Self::Watching(_) => Press::Close,
        }
    }

    pub fn screen(&self) -> Screen {
        let action = match self {
            Self::Watching(watching) => &watching.action,
            Self::Over(over) => &over.action,
            Self::Busy {
                action: Some(action),
                ..
            } => action,
            Self::Busy { action: None, .. } => return Screen::Updates,
        };
        match action {
            Action::Install(_) => Screen::Install,
            // Its "stopped reporting" card stays with the other busy cards.
            Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_)
                if matches!(self, Self::Busy { .. }) =>
            {
                Screen::Updates
            }
            // The Cleaner has no screen until batch D, so a clean or a trim is shown where a removal is.
            Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_) => {
                Screen::Apps
            }
            Action::UpdateSystem(_) | Action::UpdateSystemAndInstall(_) => Screen::Updates,
        }
    }

    /// Whether to look again every second without being asked.
    pub fn looks_again(&self) -> bool {
        matches!(
            self,
            Self::Watching(_)
                | Self::Busy {
                    why: Busy::Starting,
                    ..
                }
        )
    }

    /// A job is running: closing the window asks first, and nothing may replace this card.
    pub fn job_running(&self) -> bool {
        matches!(self, Self::Watching(_))
    }

    /// Once a second while watching; `now` in seconds since the app found the job.
    pub fn tick(&mut self, now: u64) {
        if let Self::Watching(watching) = self {
            watching.job.live.tick(now);
        }
    }

    pub fn toggle_details(&mut self) {
        match self {
            Self::Watching(watching) => watching.job.live.toggle_details(),
            Self::Over(over) => over.details_open = !over.details_open,
            Self::Busy { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_helper_protocol::{
        Activity, ErrorKind, Install, OutputLine, Phase, StatusLine, parse_status,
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
            db_lock_newer: false,
            db_lock_left: false,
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
            Answer::StoppedReporting(Box::new(running().action))
        );
        let shown = ShownKey::of(BOOT, &running());
        assert_eq!(
            decide(
                seen(Lock::Free, true, Some(running())),
                ME,
                BOOT,
                Some(&shown)
            ),
            Answer::StoppedReporting(Box::new(running().action))
        );
    }

    #[test]
    fn a_pacman_lock_newer_than_the_status_is_another_program() {
        // The killed job's own lock is older than its last status write; a newer one was taken since.
        let newer = Seen {
            db_lock_newer: true,
            ..seen(Lock::Free, true, Some(running()))
        };
        assert_eq!(decide(newer, ME, BOOT, None), Answer::OtherProgram);
    }

    /// WBS 6.22: a lock made before this boot cannot be a job's own, so whatever the status says it was left behind.
    #[test]
    fn a_lock_from_before_this_boot_is_left_behind_whatever_the_status_says() {
        let left = |status: Option<JobStatus>| Seen {
            db_lock_left: true,
            ..seen(Lock::Free, true, status)
        };
        for status in [
            None,
            Some(running()),
            Some(ended(Outcome::Ok)),
            Some(ended(Outcome::Error(ErrorKind::DatabaseLocked))),
        ] {
            assert_eq!(
                decide(left(status.clone()), ME, BOOT, None),
                Answer::LockLeftBehind,
                "{status:?}"
            );
        }
        // Another user's status counts for nothing, as before.
        let mut other = running();
        other.caller_uid = Some(ME + 1);
        assert_eq!(
            decide(left(Some(other)), ME, BOOT, None),
            Answer::LockLeftBehind
        );
        // A lock of this boot goes through the old table: nothing about 6.25b changed.
        assert_eq!(
            answer(Lock::Free, true, Some(running())),
            Answer::StoppedReporting(Box::new(running().action))
        );
        assert_eq!(answer(Lock::Free, true, None), Answer::OtherProgram);
        // A job that holds its lock, or a lock state that is not known, is not about pacman's lock at all.
        let held_or_unknown = |lock: Lock, status: Option<JobStatus>| Seen {
            db_lock_left: true,
            ..seen(lock, true, status)
        };
        assert_eq!(
            decide(
                held_or_unknown(Lock::Held(HELPER), Some(running())),
                ME,
                BOOT,
                None
            ),
            Answer::Watch(Box::new(running()))
        );
        assert_eq!(
            decide(held_or_unknown(Lock::Held(HELPER), None), ME, BOOT, None),
            Answer::Starting
        );
        assert_eq!(
            decide(
                held_or_unknown(Lock::Unknown, Some(running())),
                ME,
                BOOT,
                None
            ),
            Answer::LockUnknown
        );
    }

    #[test]
    fn the_left_behind_card_is_a_busy_card_that_offers_check_again() {
        assert_eq!(Answer::LockLeftBehind.busy(), Some(Busy::LockLeftBehind));
        let change = next(None, Answer::LockLeftBehind, BOOT);
        let card = change.now.unwrap();
        assert_eq!(
            card,
            Reattached::Busy {
                why: Busy::LockLeftBehind,
                watched: None,
                action: None
            }
        );
        assert_eq!(change.mark, None);
        assert_eq!(card.press(), Press::LookAgain);
        assert!(!card.looks_again());
        assert_eq!(card.screen(), Screen::Updates);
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
            total: None,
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

    /// Decision 0019: a status of format 2 gives a card with the helper's total; one of format 1 gives a card without.
    #[test]
    fn a_status_of_format_1_or_2_is_watched_with_or_without_the_total() {
        use crate::job_view::{JobKind, job_card};
        const V2: &str = include_str!("../../../tests/fixtures/helper-status/running-v2.json");

        let new = parse_status(V2.as_bytes()).unwrap();
        let Some(Reattached::Watching(watching)) = watch(None, &new).now else {
            panic!("a format 2 status is watched");
        };
        assert_eq!(watching.job.live.total(), Some(140_086));
        let card = job_card(&watching.job, JobKind::Update, &watching.items, None);
        assert_eq!(card.title, "Downloading packages");
        assert_eq!(
            (card.percent, card.percent_text.as_str(), card.indeterminate),
            (43, "61 kB of 140 kB", false)
        );

        // The same reading as an older helper wrote it: format 1, no total.
        let mut old = new.clone();
        old.format = 1;
        old.activity = Some(Activity::Packages {
            bytes: 61_440,
            files_done: 0,
            current: Some(0),
            total: None,
        });
        let Some(Reattached::Watching(watching)) = watch(None, &old).now else {
            panic!("a format 1 status is watched");
        };
        assert_eq!(watching.job.live.total(), None);
        let card = job_card(&watching.job, JobKind::Update, &watching.items, None);
        assert_eq!(card.title, "Downloading packages");
        assert_eq!(
            (card.percent_text.as_str(), card.indeterminate),
            ("61 kB so far", true)
        );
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

    fn watch(current: Option<Reattached>, status: &JobStatus) -> Change {
        next(current, Answer::Watch(Box::new(status.clone())), BOOT)
    }

    fn watched(status: &JobStatus) -> Reattached {
        watch(None, status).now.unwrap()
    }

    fn over(change: &Change) -> &Over {
        match &change.now {
            Some(Reattached::Over(over)) => over,
            other => panic!("not over: {other:?}"),
        }
    }

    fn id() -> JobId {
        JobId {
            helper_pid: HELPER,
            started_at: running().started_at,
        }
    }

    #[test]
    fn a_found_job_is_watched_and_fed_and_not_marked() {
        let status = running();
        let change = watch(None, &status);
        assert_eq!(change.mark, None);
        let Some(Reattached::Watching(watching)) = &change.now else {
            panic!("{change:?}");
        };
        assert_eq!(watching.id, id());
        assert_eq!(watching.items, items_of(&status.action));
        assert!(watching.job.live.heard(), "past the password");
        assert_eq!(watching.job.progress, status.progress);
        assert!(change.now.as_ref().unwrap().job_running());
        assert!(change.now.as_ref().unwrap().looks_again());
    }

    #[test]
    fn the_same_job_is_fed_only_what_is_new_and_another_starts_afresh() {
        let mut status = running();
        let mut card = watched(&status);
        card.toggle_details();
        with_line(&mut status, 3, "post-transaction hooks...");
        let mut card = watch(Some(card), &status).now.unwrap();
        card.tick(1);
        let Reattached::Watching(watching) = &card else {
            panic!("{card:?}");
        };
        assert_eq!(watching.job.live.details_text().lines().count(), 3);

        status.started_at += 10;
        let card = watch(Some(card), &status).now.unwrap();
        let Reattached::Watching(watching) = &card else {
            panic!("{card:?}");
        };
        assert!(!watching.job.live.details_open(), "a new card");
    }

    #[test]
    fn a_watched_job_that_ends_is_shown_as_seen_and_marked() {
        let status = ended(Outcome::Ok);
        let change = next(
            Some(watched(&running())),
            Answer::Ended(Box::new(status.clone())),
            BOOT,
        );
        assert_eq!(change.mark, Some(ShownKey::of(BOOT, &status)));
        let over = over(&change);
        assert!(!over.while_closed);
        assert_eq!(over.outcome, Some(Outcome::Ok));
        assert_eq!(over.finished_at, status.finished_at);
        assert_eq!(over.lines, ["upgrading glibc...", "upgrading zsh..."]);
        assert!(!change.now.as_ref().unwrap().looks_again());
        assert!(!change.now.as_ref().unwrap().job_running());
    }

    #[test]
    fn a_job_found_over_ran_while_the_app_was_closed() {
        let status = ended(Outcome::Error(ErrorKind::DatabaseLocked));
        let change = next(None, Answer::Ended(Box::new(status.clone())), BOOT);
        assert!(over(&change).while_closed);
        assert_eq!(change.mark, Some(ShownKey::of(BOOT, &status)));

        let change = next(None, Answer::Unknown(Box::new(running())), BOOT);
        assert!(over(&change).while_closed);
        assert_eq!(over(&change).outcome, None);
        assert_eq!(change.mark, Some(ShownKey::of(BOOT, &running())));
    }

    /// The card of a job that is over words a stop by the step it was on (WBS 6.29).
    #[test]
    fn a_job_that_is_over_keeps_its_last_step() {
        let mut status = ended(Outcome::Ok);
        status.step = Some(Step::GettingLists);
        let change = next(None, Answer::Ended(Box::new(status)), BOOT);
        assert_eq!(over(&change).step, Some(Step::GettingLists));

        let change = next(Some(watched(&running())), Answer::Normal, BOOT);
        assert_eq!(over(&change).step, running().step);
    }

    #[test]
    fn a_watched_job_that_leaves_nothing_behind_ends_unknown() {
        let change = next(Some(watched(&running())), Answer::Normal, BOOT);
        assert_eq!(over(&change).outcome, None);
        assert!(!over(&change).while_closed);
        assert_eq!(change.mark, Some(ShownKey::of(BOOT, &running())));
    }

    #[test]
    fn an_unknown_lock_state_keeps_the_card() {
        for current in [None, Some(watched(&running()))] {
            let change = next(current.clone(), Answer::LockUnknown, BOOT);
            assert_eq!(change.now, current);
            assert_eq!(change.mark, None);
        }
    }

    #[test]
    fn a_busy_card_goes_when_nothing_is_in_the_way_any_more() {
        let change = next(None, Answer::OtherProgram, BOOT);
        assert_eq!(
            change.now,
            Some(Reattached::Busy {
                why: Busy::OtherProgram,
                watched: None,
                action: None
            })
        );
        assert!(!change.now.as_ref().unwrap().looks_again());
        assert_eq!(next(change.now, Answer::Normal, BOOT).now, None);
        // Only "starting" looks again by itself.
        let starting = next(None, Answer::Starting, BOOT).now.unwrap();
        assert!(starting.looks_again());
        let held = next(Some(starting), Answer::HeldWithoutStatus, BOOT)
            .now
            .unwrap();
        assert!(!held.looks_again());
    }

    #[test]
    fn a_result_that_stays_on_screen_is_not_wiped_by_a_normal_answer() {
        let card = next(None, Answer::Ended(Box::new(ended(Outcome::Ok))), BOOT).now;
        assert_eq!(next(card.clone(), Answer::Normal, BOOT).now, card);
    }

    #[test]
    fn a_job_watched_until_it_stopped_reporting_did_not_run_while_closed() {
        let stopped = next(Some(watched(&running())), stopped_reporting(), BOOT);
        assert_eq!(stopped.mark, None, "its result is still to come");
        assert_eq!(
            stopped.now,
            Some(Reattached::Busy {
                why: Busy::StoppedReporting,
                watched: Some(id()),
                action: Some(Box::new(running().action))
            })
        );
        // "Check again" still stopped, then pacman is done.
        let still = next(stopped.now, stopped_reporting(), BOOT);
        let change = next(still.now, Answer::Unknown(Box::new(running())), BOOT);
        assert!(!over(&change).while_closed);
    }

    #[test]
    fn each_card_has_its_screen() {
        let mut status = running();
        assert_eq!(watched(&status).screen(), Screen::Updates);
        status.action = Action::UpdateSystemAndInstall(install_action(&status));
        assert_eq!(watched(&status).screen(), Screen::Updates);
        status.action = Action::Install(install_action(&status));
        assert_eq!(watched(&status).screen(), Screen::Install);
        let done = next(None, Answer::Unknown(Box::new(status)), BOOT).now;
        assert_eq!(done.unwrap().screen(), Screen::Install);
        let busy = next(None, Answer::OtherUser, BOOT).now.unwrap();
        assert_eq!(busy.screen(), Screen::Updates);
    }

    fn stopped_reporting() -> Answer {
        Answer::StoppedReporting(Box::new(running().action))
    }

    /// VM 2.3 (WBS 6.29): a reopened install whose helper was killed was shown under "Update system".
    #[test]
    fn a_job_that_stopped_reporting_is_shown_on_its_own_jobs_screen() {
        let mut status = running();
        let card = |status: &JobStatus| {
            let seen = answer(Lock::Free, true, Some(status.clone()));
            next(None, seen, BOOT).now.unwrap()
        };
        assert_eq!(card(&status).screen(), Screen::Updates);
        status.action = Action::Install(install_action(&status));
        assert_eq!(card(&status).screen(), Screen::Install);
        assert_eq!(card(&status).press(), Press::LookAgain);
    }

    fn install_action(status: &JobStatus) -> Install {
        Install {
            targets: vec![tidewise_helper_protocol::PackageRef {
                repo: "extra".to_string(),
                name: "zsh".to_string(),
            }],
            providers: Vec::new(),
            transaction: transaction_of(&status.action).to_vec(),
        }
    }

    #[test]
    fn a_job_this_app_ran_to_its_end_is_marked() {
        let status = ended(Outcome::Ok);
        let answer = Answer::Ended(Box::new(status.clone()));
        let key = Some(ShownKey::of(BOOT, &status));
        assert_eq!(own_job_key(&answer, status.started_at, BOOT), key);
        // The password window takes its time; the clock may differ by a little.
        assert_eq!(own_job_key(&answer, status.started_at + 5, BOOT), key);
        // An earlier job's status is not this run's.
        assert_eq!(own_job_key(&answer, status.started_at + 6, BOOT), None);
        assert_eq!(own_job_key(&Answer::OtherProgram, 0, BOOT), None);
        let unknown = Answer::Unknown(Box::new(running()));
        assert_eq!(
            own_job_key(&unknown, 0, BOOT),
            Some(ShownKey::of(BOOT, &running()))
        );
    }

    #[test]
    fn the_main_button_looks_again_closes_or_checks_for_updates() {
        let busy = next(None, Answer::OtherProgram, BOOT).now.unwrap();
        assert_eq!(busy.press(), Press::LookAgain);
        let ok = Answer::Ended(Box::new(ended(Outcome::Ok)));
        let failed = Answer::Ended(Box::new(ended(Outcome::Error(ErrorKind::DatabaseLocked))));
        // Found over: only acknowledged.
        for answer in [ok.clone(), failed.clone()] {
            let card = next(None, answer, BOOT).now.unwrap();
            assert_eq!(card.press(), Press::Close);
        }
        // Watched: "Done" closes, "Check again" checks.
        let card = next(Some(watched(&running())), ok, BOOT).now.unwrap();
        assert_eq!(card.press(), Press::Close);
        for answer in [failed, Answer::Unknown(Box::new(running()))] {
            let card = next(Some(watched(&running())), answer, BOOT).now.unwrap();
            assert_eq!(card.press(), Press::CheckUpdates);
        }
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
