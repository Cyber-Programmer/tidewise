//! The words for a job the app did not see start: board M4LiveProgress, cards 5 to 8 (WBS 6.25b). No Slint types.
//!
//! The word functions take times of day already written (`"18:43"`), so their tests do not depend on this machine's
//! time zone; `local_time` is the one place that reads it.

use crate::reattach::Busy;
use chrono::{Local, TimeZone};
use tidewise_helper_protocol::Action;

/// `HH:MM` of a Unix time in this computer's zone.
pub fn local_time(unix: u64) -> String {
    time_in(&Local, unix)
}

/// Empty for a time no calendar has.
fn time_in(_zone: &impl TimeZone, _unix: u64) -> String {
    String::new()
}

/// The status line over the running card.
pub fn still_running(_action: &Action, _started: &str) -> String {
    String::new()
}

/// The title of the card for a job that ended well.
pub fn finished_title(_action: &Action, _started: &str) -> String {
    String::new()
}

/// "41 packages were updated at 19:02, while Tidewise was closed."
pub fn finished_body(_action: &Action, _ended: &str) -> String {
    String::new()
}

/// Said first on every other card about a job that ended unwatched. `ended` is `None` when it has no result.
pub fn ran_while_closed(_action: &Action, _started: &str, _ended: Option<&str>) -> String {
    String::new()
}

/// A card that only says why nothing can be done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusyWords {
    pub title: &'static str,
    pub body: &'static str,
    /// "Check again". Without it the app looks again by itself.
    pub check_again: bool,
}

pub fn busy_words(_busy: Busy) -> BusyWords {
    BusyWords {
        title: "",
        body: "",
        check_again: false,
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
        let other_program = busy_words(Busy::OtherProgram);
        assert_eq!(other_program.title, "Another program is changing packages");
        assert_eq!(
            other_program.body,
            "Something other than Tidewise (for example pacman in a terminal) is using the package database. Wait \
             until it's done, then check again. If nothing is running, restart your computer: Tidewise never removes \
             pacman's lock itself."
        );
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
             Tidewise never removes pacman's lock itself."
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
}
