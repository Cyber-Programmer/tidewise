//! What a failed or short helper run says, the same on the install and update cards (WBS 6.5, manual check of 27 Nov).
//! Plain strings, no Slint.

use crate::reattach::LockAge;
use tidewise_helper_protocol::{Details, Downgrade, ErrorKind, Notice};
use tidewise_pacman::Blocker;

pub const DOWNLOAD_FAILED: &str = "Tidewise couldn't download the packages. Your connection may be slow or a mirror \
                                   may be down. Nothing was changed.";
pub const UPDATE_RUNNING: &str = "Another update is still running (maybe one Tidewise started earlier). Wait for it to \
                                  finish, then check again.";
pub const NOTHING_INSTALLED: &str = "Nothing was installed.";

/// The two commands the lock cards show on lines of their own with a Copy button (WBS 6.22). Copying only puts the
/// text on the clipboard: nothing here runs a command or touches the lock.
pub const LOOK_FOR_PACMAN: &str = "pgrep -a pacman";
/// What the lock cards ask for first (review 6.22 R-04): libalpm holds `db.lck` open while it works, so `fuser` finds any
/// program using it (pacman, PackageKit, pamac); it needs `sudo` to see root's open files.
pub const CHECK_LOCK_IN_USE: &str = "sudo fuser /var/lib/pacman/db.lck";
pub const REMOVE_LOCK: &str = "sudo rm /var/lib/pacman/db.lck";

/// What a `DatabaseLocked` refusal says, by what is known about pacman's `db.lck` (WBS 6.22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockedWords {
    pub body: &'static str,
    pub commands: &'static [&'static str],
}

/// The words of a `DatabaseLocked` refusal. Without a `db.lck` the refusal came from Tidewise's own job lock, so it is
/// "another update is running". A lock made before the last restart was almost certainly left behind (a clock set
/// forward after the boot can make a lock of this boot look older, so the words keep one check: `pgrep`). Any other
/// lock may be in use. Both name the commands, which the card shows on lines of their own with a Copy button.
pub fn locked_words(age: LockAge) -> LockedWords {
    const BOTH: &[&str] = &[LOOK_FOR_PACMAN, REMOVE_LOCK];
    match age {
        LockAge::Absent => LockedWords {
            body: UPDATE_RUNNING,
            commands: &[],
        },
        LockAge::LeftBehind => LockedWords {
            body: "Nothing was changed. pacman's lock file is older than the last restart, so it was almost certainly \
                   left behind by a program that stopped. To be safe, run pgrep -a pacman in a terminal: if it shows \
                   nothing, run sudo rm /var/lib/pacman/db.lck, then try again. Tidewise never removes this lock itself.",
            commands: BOTH,
        },
        LockAge::MaybeInUse => LockedWords {
            body: "Nothing was changed. Another program is using the package database (maybe an update Tidewise \
                   started earlier). Wait for it to finish, then try again. If you think nothing is running, check \
                   first: run pgrep -a pacman in a terminal. If it shows nothing, and no other program that installs \
                   or updates packages is open, remove the lock with sudo rm /var/lib/pacman/db.lck, then try again. \
                   Removing it while a package manager is working can damage the package database.",
            commands: BOTH,
        },
    }
}

/// Whether the helper's count says that not one package of the confirmed list of `listed` was installed.
pub fn nothing_installed(notices: &[Notice], listed: usize) -> bool {
    notices.iter().any(|notice| match notice {
        Notice::PackagesNotInstalled(count) => {
            listed > 0 && usize::try_from(*count).is_ok_and(|count| count >= listed)
        }
        _ => false,
    })
}

/// A notice in words. `listed` is how many packages the confirmed list had.
pub fn notice_line(notice: &Notice, listed: usize) -> String {
    if nothing_installed(std::slice::from_ref(notice), listed) {
        NOTHING_INSTALLED.to_string()
    } else {
        notice.plain_text()
    }
}

/// The title and body of the card for a refused downgrade (WBS 6.20), on the install and update cards. No terminal
/// advice.
pub fn downgrade_words(downgrade: &Downgrade) -> (String, String) {
    let (package, installed, new) = (
        downgrade.package.as_str(),
        downgrade.installed.as_str(),
        downgrade.new.as_str(),
    );
    (
        format!("This would install an older version of {package}"),
        format!(
            "Your {package} {installed} is newer than the repositories' {new}, usually because it came from a testing \
             repository or was built by hand. Tidewise doesn't downgrade packages, so nothing was changed."
        ),
    )
}

/// Said on a review when pacman could not be asked here (WBS 6.20b). The helper asks before it changes anything.
pub const NOT_ASKED: &str = "Tidewise couldn't ask pacman about this beforehand. It is asked again before anything \
                             changes.";

/// A card for something Tidewise found before the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopWords {
    pub title: String,
    pub body: String,
    pub technical: Vec<String>,
}

/// The words for a downgrade, an unknown line of pacman's or a moved database, on the install and update screens: the
/// same the helper's refusal would give. `None` for every other blocker.
pub fn stop_words(blocker: &Blocker) -> Option<StopWords> {
    let lines = |details: &Details| details.as_str().lines().map(str::to_string).collect();
    Some(match blocker {
        Blocker::Downgrade {
            package,
            installed,
            new,
        } => {
            let (title, body) = downgrade_words(&Downgrade {
                package: Details::from_raw(package),
                installed: Details::from_raw(installed),
                new: Details::from_raw(new),
            });
            StopWords {
                title,
                body,
                technical: vec![format!("{package}: {installed} -> {new}")],
            }
        }
        Blocker::UnrecognisedOutput { details } => {
            let details = Details::from_raw(details);
            StopWords {
                title: "Tidewise didn't understand pacman".to_string(),
                technical: lines(&details),
                body: ErrorKind::UnrecognisedOutput(details)
                    .plain_text()
                    .to_string(),
            }
        }
        Blocker::DatabaseMoved { path } => {
            let details = Details::from_raw(&format!("DBPath = {path}"));
            StopWords {
                title: "Your package database has been moved".to_string(),
                technical: lines(&details),
                body: ErrorKind::UnsupportedDatabaseLocation(details)
                    .plain_text()
                    .to_string(),
            }
        }
        _ => return None,
    })
}

/// The card body for a refusal or failure that has no words of its own on a screen.
pub fn refusal_text(kind: &ErrorKind) -> &'static str {
    match kind {
        // The helper's own words blame "another package manager"; the usual holder is an update still running.
        ErrorKind::DatabaseLocked => UPDATE_RUNNING,
        other => other.plain_text(),
    }
}

/// pacman's words, when the run failed because the packages (or lists) could not be downloaded and so nothing was
/// changed.
pub fn download_failure<'a>(
    kind: &'a ErrorKind,
    notices: &[Notice],
    listed: usize,
) -> Option<&'a Details> {
    let ErrorKind::PacmanFailed(details) = kind else {
        return None;
    };
    // "Nothing was changed" needs the helper's counts to agree, when it sent any.
    let something_changed = notices.iter().any(|notice| match notice {
        Notice::PackagesRemoved(_) => true,
        Notice::PackagesNotInstalled(_) => !nothing_installed(std::slice::from_ref(notice), listed),
        Notice::AuditEntryNotWritten => false,
    });
    (!something_changed && says_download_failed(details.as_str())).then_some(details)
}

/// pacman ends a failed run with the reason in brackets. The helper keeps only the first 4 KiB, so when that line was
/// cut off, the `failed retrieving file` lines before it decide.
fn says_download_failed(text: &str) -> bool {
    let closing = text.lines().rfind(|line| {
        line.starts_with("error: failed to commit transaction (")
            || line.starts_with("error: failed to synchronize all databases (")
    });
    match closing {
        Some(line) => {
            line.ends_with("(failed to retrieve some files)")
                || line.ends_with("(download library error)")
        }
        None => text
            .lines()
            .any(|line| line.starts_with("error: failed retrieving file '")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_stops_before_the_password_says_what_the_helper_would_say() {
        let downgrade = stop_words(&Blocker::Downgrade {
            package: "mesa".to_string(),
            installed: "2-1".to_string(),
            new: "1-1".to_string(),
        })
        .unwrap();
        assert_eq!(
            downgrade.title,
            "This would install an older version of mesa"
        );
        assert_eq!(downgrade.technical, ["mesa: 2-1 -> 1-1"]);

        let unknown = stop_words(&Blocker::UnrecognisedOutput {
            details: "something new\nsecond line".to_string(),
        })
        .unwrap();
        assert_eq!(unknown.title, "Tidewise didn't understand pacman");
        assert_eq!(
            unknown.body,
            "Tidewise didn't recognise part of pacman's output, so it stopped. Nothing was changed."
        );
        assert_eq!(unknown.technical, ["something new", "second line"]);

        let moved = stop_words(&Blocker::DatabaseMoved {
            path: "/srv/db".to_string(),
        })
        .unwrap();
        assert_eq!(moved.title, "Your package database has been moved");
        assert_eq!(
            moved.body,
            "Tidewise only supports pacman's standard database location for now. Nothing was changed."
        );
        assert_eq!(moved.technical, ["DBPath = /srv/db"]);
        assert_eq!(stop_words(&Blocker::NothingToInstall), None);
    }

    /// The human's words, WBS 6.20.
    #[test]
    fn a_refused_downgrade_has_exactly_these_words() {
        let (title, body) = downgrade_words(&Downgrade {
            package: Details::from_raw("mesa"),
            installed: Details::from_raw("1:26.3.0-1"),
            new: Details::from_raw("1:26.2.4-1"),
        });
        assert_eq!(title, "This would install an older version of mesa");
        assert_eq!(
            body,
            "Your mesa 1:26.3.0-1 is newer than the repositories' 1:26.2.4-1, usually because it came from a testing \
             repository or was built by hand. Tidewise doesn't downgrade packages, so nothing was changed."
        );
    }

    use super::*;

    /// Real pacman 7.1 stderr, measured in the test container with an unreachable or stalled mirror.
    const MEASURED: [&str; 6] = [
        include_str!("../../../tests/fixtures/pacman/container/download-su-unresolvable.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-su-refused.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-su-stalled.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-su-404.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-sy-unresolvable.stderr"),
        include_str!("../../../tests/fixtures/pacman/container/download-sy-stalled.stderr"),
    ];

    fn failed(text: &str) -> ErrorKind {
        ErrorKind::PacmanFailed(Details::from_raw(text))
    }

    fn is_download(text: &str, notices: &[Notice]) -> bool {
        download_failure(&failed(text), notices, 3).is_some()
    }

    #[test]
    fn the_new_texts_are_exactly_these() {
        assert_eq!(
            DOWNLOAD_FAILED,
            "Tidewise couldn't download the packages. Your connection may be slow or a mirror may be down. Nothing \
             was changed."
        );
        assert_eq!(
            UPDATE_RUNNING,
            "Another update is still running (maybe one Tidewise started earlier). Wait for it to finish, then check \
             again."
        );
        assert_eq!(NOTHING_INSTALLED, "Nothing was installed.");
    }

    #[test]
    fn every_measured_download_failure_is_recognised() {
        for text in MEASURED {
            // A failed list refresh sends no notice; a failed real run says every package is missing.
            assert!(is_download(text, &[]), "{text}");
            assert!(
                is_download(text, &[Notice::PackagesNotInstalled(3)]),
                "{text}"
            );
        }
        assert!(is_download(
            "error: failed to commit transaction (download library error)",
            &[]
        ));
    }

    /// The helper keeps only the first 4 KiB, so the closing line of a long error can be missing.
    #[test]
    fn a_cut_off_error_is_judged_by_its_retrieving_lines() {
        let line =
            "error: failed retrieving file 'a.pkg.tar.zst' from m : Could not resolve host: m\n";
        assert!(is_download(&line.repeat(200), &[]));
    }

    #[test]
    fn another_failure_is_not_called_a_download_failure() {
        // A mirror failed, another one worked, and the install then broke for its own reason.
        let recovered = "error: failed retrieving file 'a' from m : Operation too slow\n\
                         error: failed to commit transaction (conflicting files)";
        for text in [
            recovered,
            "error: failed to commit transaction (conflicting files)",
            "error: x",
            "",
        ] {
            assert!(!is_download(text, &[]), "{text}");
        }
        assert!(download_failure(&ErrorKind::DatabaseLocked, &[], 3).is_none());
    }

    /// "Nothing was changed" is only said when the helper's own count agrees.
    #[test]
    fn a_run_that_changed_something_is_not_called_a_download_failure() {
        let text = MEASURED[0];
        assert!(!is_download(text, &[Notice::PackagesNotInstalled(2)]));
        assert!(!is_download(text, &[Notice::PackagesRemoved(1)]));
    }

    #[test]
    fn nothing_installed_is_said_so() {
        let missing = Notice::PackagesNotInstalled;
        assert_eq!(notice_line(&missing(42), 42), "Nothing was installed.");
        assert_eq!(notice_line(&missing(1), 1), "Nothing was installed.");
        assert_eq!(
            notice_line(&missing(2), 42),
            "2 packages from your list were not installed."
        );
        assert_eq!(
            notice_line(&Notice::PackagesRemoved(1), 1),
            "1 package was removed."
        );
    }

    #[test]
    fn a_held_lock_does_not_blame_another_package_manager() {
        assert_eq!(refusal_text(&ErrorKind::DatabaseLocked), UPDATE_RUNNING);
        assert_eq!(
            refusal_text(&ErrorKind::SystemOutOfDate),
            ErrorKind::SystemOutOfDate.plain_text()
        );
    }

    /// WBS 6.22, board M4LiveProgress (the human's words, 2 Dec 2026, `fuser` from the review's R-04). The commands are
    /// shown on lines of their own with a Copy button; the body names them too.
    #[test]
    fn a_database_locked_refusal_says_what_the_locks_age_allows() {
        const BOTH: &[&str] = &[CHECK_LOCK_IN_USE, REMOVE_LOCK];
        assert_eq!(CHECK_LOCK_IN_USE, "sudo fuser /var/lib/pacman/db.lck");
        assert_eq!(REMOVE_LOCK, "sudo rm /var/lib/pacman/db.lck");
        assert_eq!(
            locked_words(LockAge::Absent),
            LockedWords {
                body: UPDATE_RUNNING,
                commands: &[]
            }
        );
        assert_eq!(
            locked_words(LockAge::LeftBehind),
            LockedWords {
                body: "Nothing was changed. pacman's lock file is older than the last restart, so it was almost \
                       certainly left behind by a program that stopped. To be safe, run sudo fuser \
                       /var/lib/pacman/db.lck in a terminal: if it prints nothing, run sudo rm /var/lib/pacman/db.lck, \
                       then try again. Tidewise never removes this lock itself.",
                commands: BOTH
            }
        );
        assert_eq!(
            locked_words(LockAge::MaybeInUse),
            LockedWords {
                body: "Nothing was changed. Another program is using the package database (maybe an update Tidewise \
                       started earlier). Wait for it to finish, then try again. If you think nothing is running, check \
                       first: run sudo fuser /var/lib/pacman/db.lck in a terminal. If it prints nothing, nothing is \
                       using the lock: remove it with sudo rm /var/lib/pacman/db.lck, then try again. Removing it \
                       while a package manager is working can damage the package database.",
                commands: BOTH
            }
        );
    }
}
