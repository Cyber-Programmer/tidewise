//! The words for a job the app did not see start: board M4LiveProgress, cards 5 to 8 (WBS 6.25b). No Slint types.
//!
//! The word functions take times of day already written (`"18:43"`), so their tests do not depend on this machine's
//! time zone; `local_time` is the one place that reads it.

use crate::failure_words::{CHECK_LOCK_IN_USE, REMOVE_LOCK};
use crate::reattach::{Busy, transaction_of};
use chrono::{Local, TimeZone, Timelike};
use tidewise_helper_protocol::Action;

/// `HH:MM` of a Unix time in this computer's zone.
pub fn local_time(unix: u64) -> String {
    time_in(&Local, unix)
}

/// Empty for a time no calendar has.
fn time_in(zone: &impl TimeZone, unix: u64) -> String {
    i64::try_from(unix)
        .ok()
        .and_then(|seconds| zone.timestamp_opt(seconds, 0).single())
        .map(|time| format!("{:02}:{:02}", time.hour(), time.minute()))
        .unwrap_or_default()
}

/// "update", or "install of go and 2 more": what the job is called mid-sentence.
pub(crate) fn job_name(action: &Action) -> String {
    match action {
        Action::UpdateSystem(_) | Action::UpdateSystemAndInstall(_) => "update".to_string(),
        Action::Remove(_) => "uninstall".to_string(),
        Action::CleanPackageCache(_) => "old package file clean-up".to_string(),
        Action::TrimJournal(_) => "old journal entry clean-up".to_string(),
        Action::Install(install) => match install.targets.split_first() {
            Some((first, [])) => format!("install of {}", first.name),
            Some((first, more)) => format!("install of {} and {} more", first.name, more.len()),
            None => "install".to_string(),
        },
    }
}

/// The status line over the running card.
pub fn still_running(action: &Action, started: &str) -> String {
    format!(
        "An {} you started at {started} is still running. Here is where it is.",
        job_name(action)
    )
}

/// The title of the card for a job that ended well.
pub fn finished_title(action: &Action, started: &str) -> String {
    format!("The {} you started at {started} finished", job_name(action))
}

/// "41 packages were updated at 19:02, while Tidewise was closed."
pub fn finished_body(action: &Action, ended: &str) -> String {
    // What a clean freed is not in the action, so no number is claimed.
    if let Action::CleanPackageCache(_) = action {
        return format!("The package cache was cleaned at {ended}, while Tidewise was closed.");
    }
    if let Action::TrimJournal(_) = action {
        return format!("Old journal entries were removed at {ended}, while Tidewise was closed.");
    }
    let count = match action {
        Action::Remove(remove) => remove.transaction.len(),
        _ => transaction_of(action).len(),
    };
    let packages = if count == 1 {
        "package was"
    } else {
        "packages were"
    };
    let done = match action {
        Action::Install(_) => "installed",
        Action::UpdateSystem(_) | Action::UpdateSystemAndInstall(_) => "updated",
        Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_) => "removed",
    };
    format!("{count} {packages} {done} at {ended}, while Tidewise was closed.")
}

/// Said first on every other card about a job that ended unwatched. `ended` is `None` when it has no result.
pub fn ran_while_closed(action: &Action, started: &str, ended: Option<&str>) -> String {
    let how = match ended {
        Some(ended) => format!("ended at {ended},"),
        None => "ran".to_string(),
    };
    format!(
        "The {} you started at {started} {how} while Tidewise was closed.",
        job_name(action)
    )
}

/// A card that only says why nothing can be done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyWords {
    pub title: &'static str,
    pub body: &'static str,
    /// Each one is shown on a line of its own with a Copy button (WBS 6.22). Copying runs nothing.
    pub commands: &'static [&'static str],
    /// "Check again". Without it the app looks again by itself.
    pub check_again: bool,
}

const WAIT: &str = "Wait until it's done, then check again.";

/// The two commands of the lock cards (WBS 6.22): what to look at first, then the removal. Shown on lines of their own
/// with a Copy button; nothing runs them, and Tidewise never removes pacman's lock itself.
const LOCK_COMMANDS: &[&str] = &[CHECK_LOCK_IN_USE, REMOVE_LOCK];

pub fn busy_words(busy: Busy) -> BusyWords {
    let (title, body) = match busy {
        Busy::OtherProgram => (
            "Another program is changing packages",
            "Something other than Tidewise (for example pacman in a terminal) is using the package database. Wait \
             until it's done, then check again. If you think nothing is running, check first: run sudo fuser \
             /var/lib/pacman/db.lck in a terminal. If it prints nothing, nothing is using the lock: remove it with \
             sudo rm /var/lib/pacman/db.lck, then choose Check again. Removing it while a package manager is working \
             can damage the package database.",
        ),
        Busy::LockLeftBehind => (
            "pacman's lock was left behind",
            "pacman's lock file is older than the last restart, so it was almost certainly left behind by a program \
             that stopped. While it is there, nothing can be installed or updated. To be safe, check first: run sudo \
             fuser /var/lib/pacman/db.lck in a terminal. If it prints nothing, nothing is using the lock: run sudo rm \
             /var/lib/pacman/db.lck, then choose Check again. Tidewise never removes this lock itself.",
        ),
        Busy::OtherUser => (
            "Tidewise is changing packages for another user on this computer",
            WAIT,
        ),
        Busy::Starting => ("Tidewise is starting a job", "This takes a moment."),
        Busy::HeldWithoutStatus => ("Tidewise is changing packages", WAIT),
        Busy::StoppedReporting => (
            "Tidewise's job stopped reporting",
            "pacman may still be working. Wait a few minutes, then check again. Don't restart your computer yet: \
             Tidewise never removes pacman's lock itself.\nSee the troubleshooting guide: \
             /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
             (github.com/Cyber-Programmer/tidewise).",
        ),
    };
    let names_the_lock = matches!(busy, Busy::OtherProgram | Busy::LockLeftBehind);
    BusyWords {
        title,
        body,
        commands: if names_the_lock { LOCK_COMMANDS } else { &[] },
        check_again: busy != Busy::Starting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    use tidewise_helper_protocol::{Install, PackageRef, TransactionItem, UpdateSystem};

    fn item(name: &str) -> TransactionItem {
        TransactionItem {
            repo: "extra".to_string(),
            name: name.to_string(),
            version: "2-1".to_string(),
        }
    }

    fn items(count: usize) -> Vec<TransactionItem> {
        (0..count).map(|n| item(&format!("p{n}"))).collect()
    }

    fn update(count: usize) -> Action {
        Action::UpdateSystem(UpdateSystem {
            transaction: items(count),
        })
    }

    fn install(targets: &[&str], count: usize) -> Install {
        Install {
            targets: targets
                .iter()
                .map(|name| PackageRef {
                    repo: "extra".to_string(),
                    name: (*name).to_string(),
                })
                .collect(),
            providers: Vec::new(),
            transaction: items(count),
        }
    }

    #[test]
    fn a_time_of_day_is_written_in_the_given_zone() {
        // 2026-11-30 13:43:00 UTC.
        let unix = 1_796_046_180;
        assert_eq!(time_in(&FixedOffset::east_opt(0).unwrap(), unix), "13:43");
        assert_eq!(
            time_in(&FixedOffset::east_opt(5 * 3600).unwrap(), unix),
            "18:43"
        );
        assert_eq!(
            time_in(&FixedOffset::west_opt(14 * 3600).unwrap(), unix),
            "23:43"
        );
        assert_eq!(time_in(&FixedOffset::east_opt(0).unwrap(), u64::MAX), "");
    }

    #[test]
    fn a_running_job_is_named_with_its_start() {
        assert_eq!(
            still_running(&update(41), "18:43"),
            "An update you started at 18:43 is still running. Here is where it is."
        );
        assert_eq!(
            still_running(
                &Action::UpdateSystemAndInstall(install(&["go"], 3)),
                "18:43"
            ),
            "An update you started at 18:43 is still running. Here is where it is."
        );
        assert_eq!(
            still_running(&Action::Install(install(&["go"], 1)), "18:43"),
            "An install of go you started at 18:43 is still running. Here is where it is."
        );
        assert_eq!(
            still_running(
                &Action::Install(install(&["go", "rust", "zig"], 9)),
                "07:05"
            ),
            "An install of go and 2 more you started at 07:05 is still running. Here is where it is."
        );
    }

    #[test]
    fn a_finished_job_says_how_many_and_when() {
        assert_eq!(
            finished_title(&update(41), "18:43"),
            "The update you started at 18:43 finished"
        );
        assert_eq!(
            finished_body(&update(41), "19:02"),
            "41 packages were updated at 19:02, while Tidewise was closed."
        );
        assert_eq!(
            finished_body(&update(1), "19:02"),
            "1 package was updated at 19:02, while Tidewise was closed."
        );
        let one = Action::Install(install(&["go"], 1));
        assert_eq!(
            finished_title(&one, "18:43"),
            "The install of go you started at 18:43 finished"
        );
        assert_eq!(
            finished_body(&one, "19:02"),
            "1 package was installed at 19:02, while Tidewise was closed."
        );
    }

    #[test]
    fn a_job_that_did_not_end_well_says_it_ran_while_closed() {
        assert_eq!(
            ran_while_closed(&update(2), "18:43", Some("19:02")),
            "The update you started at 18:43 ended at 19:02, while Tidewise was closed."
        );
        assert_eq!(
            ran_while_closed(&Action::Install(install(&["go"], 1)), "18:43", None),
            "The install of go you started at 18:43 ran while Tidewise was closed."
        );
    }

    #[test]
    fn the_busy_cards_have_the_boards_words() {
        // The words of "Another program is changing packages" are pinned in the test of the two lock cards.
        let other_user = busy_words(Busy::OtherUser);
        assert_eq!(
            other_user.title,
            "Tidewise is changing packages for another user on this computer"
        );
        assert_eq!(other_user.body, "Wait until it's done, then check again.");
        let starting = busy_words(Busy::Starting);
        assert_eq!(starting.title, "Tidewise is starting a job");
        assert_eq!(starting.body, "This takes a moment.");
        let held = busy_words(Busy::HeldWithoutStatus);
        assert_eq!(held.title, "Tidewise is changing packages");
        assert_eq!(held.body, "Wait until it's done, then check again.");
        let stopped = busy_words(Busy::StoppedReporting);
        assert_eq!(stopped.title, "Tidewise's job stopped reporting");
        assert_eq!(
            stopped.body,
            "pacman may still be working. Wait a few minutes, then check again. Don't restart your computer yet: \
             Tidewise never removes pacman's lock itself.\nSee the troubleshooting guide: \
             /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
             (github.com/Cyber-Programmer/tidewise)."
        );
        for busy in [
            Busy::OtherProgram,
            Busy::OtherUser,
            Busy::HeldWithoutStatus,
            Busy::StoppedReporting,
        ] {
            assert!(busy_words(busy).check_again, "{busy:?}");
        }
        assert!(!starting.check_again);
    }

    /// WBS 6.22, board M4LiveProgress cards 7a and 7b (the human's words, 2 Dec 2026, `fuser` from the review's R-04).
    #[test]
    fn the_two_lock_cards_say_what_to_check_and_show_the_commands_on_their_own() {
        let both: &[&str] = &[
            "sudo fuser /var/lib/pacman/db.lck",
            "sudo rm /var/lib/pacman/db.lck",
        ];
        let left = busy_words(Busy::LockLeftBehind);
        assert_eq!(left.title, "pacman's lock was left behind");
        assert_eq!(
            left.body,
            "pacman's lock file is older than the last restart, so it was almost certainly left behind by a program \
             that stopped. While it is there, nothing can be installed or updated. To be safe, check first: run sudo \
             fuser /var/lib/pacman/db.lck in a terminal. If it prints nothing, nothing is using the lock: run sudo rm \
             /var/lib/pacman/db.lck, then choose Check again. Tidewise never removes this lock itself."
        );
        assert_eq!((left.commands, left.check_again), (both, true));

        let other = busy_words(Busy::OtherProgram);
        assert_eq!(other.title, "Another program is changing packages");
        assert_eq!(
            other.body,
            "Something other than Tidewise (for example pacman in a terminal) is using the package database. Wait \
             until it's done, then check again. If you think nothing is running, check first: run sudo fuser \
             /var/lib/pacman/db.lck in a terminal. If it prints nothing, nothing is using the lock: remove it with \
             sudo rm /var/lib/pacman/db.lck, then choose Check again. Removing it while a package manager is working \
             can damage the package database."
        );
        assert_eq!((other.commands, other.check_again), (both, true));
        // No other card names a command: they never touch pacman's lock.
        for busy in [
            Busy::OtherUser,
            Busy::Starting,
            Busy::HeldWithoutStatus,
            Busy::StoppedReporting,
        ] {
            assert!(busy_words(busy).commands.is_empty(), "{busy:?}");
        }
    }
}
