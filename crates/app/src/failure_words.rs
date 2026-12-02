//! What a failed or short helper run says, the same on the install and update cards (WBS 6.5, manual check of 27 Nov).
//! Plain strings, no Slint.

use crate::reattach::LockAge;
#[cfg(test)]
use tidewise_helper_protocol::StopReason;
use tidewise_helper_protocol::{Details, Downgrade, ErrorKind, Notice};
use tidewise_pacman::Blocker;

pub const DOWNLOAD_FAILED: &str = "Tidewise couldn't download the packages. Your connection may be slow or a mirror \
                                   may be down. Nothing was changed.";
pub const UPDATE_RUNNING: &str = "Another update is still running (maybe one Tidewise started earlier). Wait for it to \
                                  finish, then check again.";
pub const NOTHING_INSTALLED: &str = "Nothing was installed.";

/// The two commands the lock cards show on lines of their own with a Copy button (WBS 6.22). Copying only puts the
/// text on the clipboard: nothing here runs a command or touches the lock.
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
/// forward after the boot can make a lock of this boot look older, so the words keep one check: `sudo fuser`). Any other
/// lock may be in use. Both name the commands, which the card shows on lines of their own with a Copy button.
pub fn locked_words(age: LockAge) -> LockedWords {
    const BOTH: &[&str] = &[CHECK_LOCK_IN_USE, REMOVE_LOCK];
    match age {
        LockAge::Absent => LockedWords {
            body: UPDATE_RUNNING,
            commands: &[],
        },
        LockAge::LeftBehind => LockedWords {
            body: "Nothing was changed. pacman's lock file is older than the last restart, so it was almost certainly \
                   left behind by a program that stopped. To be safe, run sudo fuser /var/lib/pacman/db.lck in a \
                   terminal: if it prints nothing, run sudo rm /var/lib/pacman/db.lck, then try again. Tidewise never \
                   removes this lock itself.",
            commands: BOTH,
        },
        LockAge::MaybeInUse => LockedWords {
            body: "Nothing was changed. Another program is using the package database (maybe an update Tidewise \
                   started earlier). Wait for it to finish, then try again. If you think nothing is running, check \
                   first: run sudo fuser /var/lib/pacman/db.lck in a terminal. If it prints nothing, nothing is using \
                   the lock: remove it with sudo rm /var/lib/pacman/db.lck, then try again. Removing it while a package \
                   manager is working can damage the package database.",
            commands: BOTH,
        },
    }
}

/// Which card the words are for: an install says "nothing", an update says "no package" once the lists may have moved in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Install,
    Update,
}

/// What a failure does to the title of the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Title {
    /// "Tidewise couldn't install X" / "Tidewise couldn't update your system".
    Default,
    /// "Installing X ended with an error" / "The update ended with an error": pacman may have stopped part way.
    Ended,
    /// The words bring their own title.
    Own(String),
}

/// The words of a failed job's card (WBS 6.7a): cause, then what changed, then what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureWords {
    pub title: Title,
    pub body: String,
    /// Under "Technical details".
    pub technical: Vec<String>,
    /// Commands shown on lines of their own with a Copy button.
    pub commands: Vec<String>,
    /// Add the report line ("Report problems at …").
    pub report: bool,
    /// Add one line per helper notice under the body (the words do not already say what changed).
    pub notice_lines: bool,
}

/// The words for a result the helper sent as an error. `listed` is how many packages the confirmed list had.
pub fn failure_words(
    kind: &ErrorKind,
    notices: &[Notice],
    listed: usize,
    screen: Screen,
    lock: LockAge,
) -> FailureWords {
    let _ = (kind, notices, listed, screen, lock);
    FailureWords {
        title: Title::Default,
        body: String::new(),
        technical: Vec::new(),
        commands: Vec::new(),
        report: false,
        notice_lines: false,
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

    // ---- WBS 6.7a: pacman's failures and the helper's own stops in plain words -----------------------------------
    // Cause, then what changed, then what to do. The words are the human's (board M4ErrorStates).

    const NOTHING: &str = "Nothing was changed.";
    const NO_PACKAGE: &str = "No package was changed.";
    const SOME: &str =
        "Some changes were made before it stopped. Check Apps to see what is installed.";
    const CHECK_APPS: &str = "Check Apps to see what is installed.";
    const KEYRING_COMMAND: &str = "sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su";
    const REPORT_LINE: &str = "Report problems at github.com/Cyber-Programmer/tidewise/issues";

    const DISK_BEFORE: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-before.real.stderr");
    const DISK_AFTER: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-after.real.stderr");
    const DISK_DOWNLOAD: &str =
        include_str!("../../../tests/fixtures/pacman-failure/disk-download-unchecked.real.stderr");
    const CONFLICT_OWNED: &str =
        include_str!("../../../tests/fixtures/pacman-failure/conflict-owned.real.stderr");
    const UPDATE_CONFLICT: &str =
        include_str!("../../../tests/fixtures/pacman-failure/update-conflict-owned.real.stderr");
    const KEY_MISSING: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-unknown-key.real.stderr");
    const UNKNOWN_TRUST: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-unknown-trust.real.stderr");
    const MARGINAL: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-marginal.real.stderr");
    const INVALID: &str =
        include_str!("../../../tests/fixtures/pacman-failure/signature-damaged.real.stderr");
    const CHECKSUM: &str =
        include_str!("../../../tests/fixtures/pacman-failure/checksum-damaged.real.stderr");

    fn words_for(kind: ErrorKind, notices: &[Notice], screen: Screen) -> FailureWords {
        failure_words(&kind, notices, 3, screen, LockAge::Absent)
    }

    fn pacman(text: &str, notices: &[Notice], screen: Screen) -> FailureWords {
        words_for(failed(text), notices, screen)
    }

    fn stopped(reason: StopReason, notices: &[Notice], screen: Screen) -> FailureWords {
        words_for(ErrorKind::HelperStopped(reason), notices, screen)
    }

    /// What the card says changed when pacman's own closing line proves nothing was touched.
    fn safe(screen: Screen) -> &'static str {
        match screen {
            Screen::Install => NOTHING,
            Screen::Update => NO_PACKAGE,
        }
    }

    #[test]
    fn every_measured_download_failure_is_a_download_failure() {
        for text in MEASURED {
            let words = pacman(text, &[], Screen::Install);
            assert!(
                words
                    .body
                    .starts_with("Tidewise couldn't download the packages."),
                "{text}"
            );
            // The text is pacman's, and stays under the technical details.
            assert_eq!(words.technical, text.lines().collect::<Vec<_>>());
        }
        assert_eq!(
            pacman(
                MEASURED[0],
                &[Notice::PackagesNotInstalled(3)],
                Screen::Install
            )
            .body,
            DOWNLOAD_FAILED
        );
    }

    /// An update's real run happens after the lists moved in: "No package", never "Nothing". A refresh of the lists
    /// (the last two) changed no list that matters.
    #[test]
    fn a_download_failure_of_an_update_does_not_say_nothing_once_the_lists_may_have_moved() {
        let cause = "Tidewise couldn't download the packages. Your connection may be slow or a mirror may be down.";
        for (index, text) in MEASURED.iter().enumerate() {
            let refresh = index >= 4;
            let last = if refresh { NOTHING } else { NO_PACKAGE };
            assert_eq!(
                pacman(text, &[], Screen::Update).body,
                format!("{cause} {last}"),
                "{index}"
            );
        }
    }

    #[test]
    fn a_full_disk_while_downloading_is_not_blamed_on_the_connection() {
        let words = pacman(DISK_DOWNLOAD, &[], Screen::Install);
        assert_eq!(
            words.body,
            "There isn't enough free disk space for this. Nothing was changed. Free some space, then try again."
        );
    }

    #[test]
    fn every_measured_class_has_its_words_on_both_cards() {
        for (name, text, install, update) in [
            (
                "disk full",
                DISK_BEFORE,
                "There isn't enough free disk space for this. Nothing was changed. Free some space, then try again.",
                "There isn't enough free disk space for this. No package was changed. Free some space, then try again.",
            ),
            (
                "conflict",
                CONFLICT_OWNED,
                "A file this package wants to install is already on your computer. Tidewise doesn't overwrite files. Nothing was changed. The technical details name the file and the package that owns it, if any.",
                "A file this package wants to install is already on your computer. Tidewise doesn't overwrite files. No package was changed. The technical details name the file and the package that owns it, if any.",
            ),
            (
                "update conflict",
                UPDATE_CONFLICT,
                "A file this package wants to install is already on your computer. Tidewise doesn't overwrite files. Nothing was changed. The technical details name the file and the package that owns it, if any.",
                "A file this package wants to install is already on your computer. Tidewise doesn't overwrite files. No package was changed. The technical details name the file and the package that owns it, if any.",
            ),
            (
                "damaged signature",
                INVALID,
                "The downloaded package was damaged, so pacman refused it. Nothing was changed. The damaged file was removed. Please try again.",
                "The downloaded package was damaged, so pacman refused it. No package was changed. The damaged file was removed. Please try again.",
            ),
            (
                "damaged checksum",
                CHECKSUM,
                "The downloaded package was damaged, so pacman refused it. Nothing was changed. The damaged file was removed. Please try again.",
                "The downloaded package was damaged, so pacman refused it. No package was changed. The damaged file was removed. Please try again.",
            ),
        ] {
            let on_install = pacman(text, &[], Screen::Install);
            let on_update = pacman(text, &[], Screen::Update);
            assert_eq!(on_install.body, install, "{name}");
            assert_eq!(on_update.body, update, "{name}");
            // pacman's words, untouched, and no command to copy.
            assert_eq!(
                on_install.technical,
                text.lines().collect::<Vec<_>>(),
                "{name}"
            );
            assert!(
                on_install.commands.is_empty() && on_update.commands.is_empty(),
                "{name}"
            );
            assert_eq!(on_install.title, Title::Default, "{name}");
            assert!(!on_install.report, "{name}");
        }
    }

    /// The keyring words, with the documented fix as a Copy row: never a button that runs it (golden rule 4).
    #[test]
    fn a_signature_the_keyring_cannot_trust_names_the_documented_fix_to_copy() {
        for (name, text) in [
            ("key missing", KEY_MISSING),
            ("unknown trust", UNKNOWN_TRUST),
            ("marginal trust", MARGINAL),
        ] {
            let install = pacman(text, &[], Screen::Install);
            assert_eq!(
                install.body,
                "A package's signature couldn't be trusted, usually because your system's list of trusted keys is out of date. Nothing was changed. Run this in a terminal, then try again in Tidewise:",
                "{name}"
            );
            assert_eq!(install.commands, [KEYRING_COMMAND], "{name}");
            let update = pacman(text, &[], Screen::Update);
            assert!(
                update
                    .body
                    .contains(" No package was changed. Run this in a terminal"),
                "{name}"
            );
            assert_eq!(update.commands, [KEYRING_COMMAND], "{name}");
        }
        // Not for a damaged file: the keyring is not the cause there.
        assert!(pacman(INVALID, &[], Screen::Install).commands.is_empty());
        assert!(pacman(CHECKSUM, &[], Screen::Install).commands.is_empty());
    }

    /// pacman registers the package it failed to unpack and the helper sends no notice: never "nothing".
    #[test]
    fn a_failure_after_changes_never_says_nothing() {
        let first = "A file couldn't be written to disk, most often because the disk is full. pacman stopped part way, so a package may be marked as installed although some of its files are missing.";
        let install = pacman(DISK_AFTER, &[], Screen::Install);
        assert_eq!(
            install.body,
            format!(
                "{first} Free some space, then install it again. Check Apps to see what is installed."
            )
        );
        let update = pacman(DISK_AFTER, &[], Screen::Update);
        assert_eq!(
            update.body,
            format!(
                "{first} Don't restart your computer yet: a half-written system package can stop it from starting. Free some space, then reinstall the package the technical details name (sudo pacman -S <name>). Check Apps to see what is installed."
            )
        );
        // Whatever the counts say.
        for notices in [
            vec![],
            vec![Notice::PackagesNotInstalled(3)],
            vec![Notice::PackagesRemoved(1)],
        ] {
            for screen in [Screen::Install, Screen::Update] {
                let body = pacman(DISK_AFTER, &notices, screen).body;
                assert!(!body.contains("Nothing was changed"), "{body}");
                assert!(!body.contains("No package was changed"), "{body}");
            }
        }
    }

    /// The helper's counts decide when pacman's closing line is gone, and a count of something changed beats the words.
    #[test]
    fn what_changed_comes_from_the_closing_line_or_the_counts() {
        let cut = "error: Partition /opt/x too full: 257 blocks needed, 16 blocks free\n";
        let cause = "There isn't enough free disk space for this.";
        let tail = "Free some space, then try again.";
        // No closing line and no count: nothing is claimed.
        assert_eq!(
            pacman(cut, &[], Screen::Install).body,
            format!("{cause} {CHECK_APPS} {tail}")
        );
        // The count says no package of the list was installed and none was removed.
        assert_eq!(
            pacman(cut, &[Notice::PackagesNotInstalled(3)], Screen::Install).body,
            format!("{cause} {NOTHING} {tail}")
        );
        // Something changed, whatever pacman's closing line says: the counts win.
        for notices in [
            vec![Notice::PackagesNotInstalled(2)],
            vec![Notice::PackagesRemoved(1)],
            vec![Notice::PackagesNotInstalled(3), Notice::PackagesRemoved(1)],
        ] {
            for text in [DISK_BEFORE, cut] {
                let words = pacman(text, &notices, Screen::Install);
                assert_eq!(words.body, format!("{cause} {SOME} {tail}"), "{notices:?}");
                assert!(words.notice_lines, "the notice lines say how much");
            }
        }
    }

    #[test]
    fn an_error_that_is_not_one_of_these_keeps_the_generic_card() {
        for screen in [Screen::Install, Screen::Update] {
            for text in [
                "error: x",
                "error: failed to prepare transaction (conflicting dependencies)",
                "",
            ] {
                let words = pacman(text, &[], screen);
                assert_eq!(
                    words.body,
                    "The package manager stopped with an error. The technical details show what it said.\nCheck Apps to see what is installed.",
                    "{text}"
                );
                assert_eq!(words.title, Title::Ended);
                assert!(words.notice_lines);
                assert_eq!(words.technical, text.lines().collect::<Vec<_>>());
            }
        }
    }

    /// The helper's stops, each with its own words: the sentence of before 6.7a goes under the technical details.
    #[test]
    fn every_stop_of_the_helper_has_its_words() {
        use StopReason::*;
        let again = "Tidewise couldn't read pacman's answer.";
        let lists = "Tidewise couldn't prepare the refreshed package lists.";
        let bug = "This looks like a problem in Tidewise.";
        let folder = "Tidewise's own folder for this check wasn't as expected, so it stopped. Nothing was changed. Please try again. If it happens again, restart the computer.";
        let lock = "An earlier update was interrupted and left a lock in Tidewise's own copy of the package lists. Nothing was changed. Please restart the computer, then try again.";
        let signing = "A repository stopped signing its package list, so the refreshed list was not used. Nothing was changed.";
        let working = "Tidewise's helper couldn't prepare its working folder. Nothing was changed. Please restart the computer, then try again.";
        for screen in [Screen::Install, Screen::Update] {
            let s = safe(screen);
            let table: Vec<(StopReason, String, bool)> = vec![
                (
                    InstalledListUnreadable,
                    format!("{again} {s} Please try again."),
                    false,
                ),
                (
                    UpdatesListUnreadable,
                    format!("{again} {s} Please try again."),
                    false,
                ),
                (
                    ListsFolderUnusable,
                    format!(
                        "{lists} {s} Please try again. If it happens again, restart the computer."
                    ),
                    false,
                ),
                (
                    ListUntrusted,
                    format!(
                        "{lists} {s} Please try again. If it happens again, restart the computer."
                    ),
                    false,
                ),
                (
                    ListsNotCopied,
                    format!(
                        "{lists} {s} Please try again. If it happens again, restart the computer."
                    ),
                    false,
                ),
                (CheckFolderUnexpected, folder.to_string(), false),
                (PrivateLockLeft, lock.to_string(), false),
                (RepositoryStoppedSigning, signing.to_string(), false),
                (OutputTooLong, format!("{bug} {s} Please report it."), true),
                (
                    DryRunUnreadable,
                    format!("{bug} {s} Please report it."),
                    true,
                ),
                (
                    DetailsUnreadable,
                    format!("{bug} {s} Please report it."),
                    true,
                ),
                (
                    VersionUnreadable,
                    format!("{bug} {s} Please report it."),
                    true,
                ),
                (
                    VersionsNotCompared,
                    format!("{bug} {s} Please report it."),
                    true,
                ),
                (WorkFolderUnusable, working.to_string(), false),
                (JobFolderUnusable, working.to_string(), false),
                // These can come from the real run: nothing is claimed without a count that says so.
                (
                    TimedOut,
                    format!("pacman took too long and was stopped. {CHECK_APPS}"),
                    false,
                ),
                (
                    KilledBySignal,
                    format!("pacman was stopped before it finished. {CHECK_APPS}"),
                    false,
                ),
                (
                    SilentExit(2),
                    format!("pacman stopped without saying why. {CHECK_APPS}"),
                    false,
                ),
                (
                    OutputNotRead,
                    format!("Tidewise lost track of pacman's output. {CHECK_APPS}"),
                    false,
                ),
                (
                    PacmanNotStarted,
                    format!(
                        "Tidewise's helper couldn't run pacman. {CHECK_APPS} If this keeps happening, reinstall Tidewise."
                    ),
                    false,
                ),
                (
                    CommandNotBuilt,
                    format!(
                        "Tidewise's helper couldn't run pacman. {CHECK_APPS} If this keeps happening, reinstall Tidewise."
                    ),
                    false,
                ),
            ];
            assert_eq!(table.len(), 21);
            for (reason, body, report) in table {
                let words = stopped(reason, &[], screen);
                assert_eq!(words.body, body, "{reason:?} {screen:?}");
                assert_eq!(words.report, report, "{reason:?}");
                assert_eq!(words.title, Title::Default, "{reason:?}");
                assert!(words.commands.is_empty(), "{reason:?}");
                assert_eq!(
                    words.technical,
                    [format!(
                        "Helper code: {} \u{2014} {}",
                        reason.code(),
                        reason.technical_text()
                    )],
                    "{reason:?}"
                );
            }
        }
    }

    #[test]
    fn a_stop_that_may_follow_the_real_run_says_what_the_counts_say() {
        let nothing = [Notice::PackagesNotInstalled(3)];
        for (reason, cause) in [
            (
                StopReason::TimedOut,
                "pacman took too long and was stopped.",
            ),
            (
                StopReason::KilledBySignal,
                "pacman was stopped before it finished.",
            ),
            (
                StopReason::SilentExit(1),
                "pacman stopped without saying why.",
            ),
            (
                StopReason::OutputNotRead,
                "Tidewise lost track of pacman's output.",
            ),
        ] {
            assert_eq!(
                stopped(reason, &nothing, Screen::Install).body,
                format!("{cause} {NOTHING}")
            );
            assert_eq!(
                stopped(reason, &nothing, Screen::Update).body,
                format!("{cause} {NO_PACKAGE}")
            );
            assert_eq!(
                stopped(reason, &[Notice::PackagesRemoved(1)], Screen::Install).body,
                format!("{cause} {SOME}")
            );
        }
        assert_eq!(
            stopped(StopReason::PacmanNotStarted, &nothing, Screen::Install).body,
            format!(
                "Tidewise's helper couldn't run pacman. {NOTHING} If this keeps happening, reinstall Tidewise."
            )
        );
    }

    #[test]
    fn a_helper_that_is_from_another_build_says_to_reopen_tidewise() {
        for screen in [Screen::Install, Screen::Update] {
            assert_eq!(
                words_for(ErrorKind::VersionMismatch, &[], screen).body,
                "Tidewise was updated while it was open. Close it and open it again. Nothing was changed."
            );
        }
    }

    #[test]
    fn the_report_line_is_the_one_of_the_error_panel() {
        assert_eq!(
            REPORT_LINE,
            "Report problems at github.com/Cyber-Programmer/tidewise/issues"
        );
    }

    #[test]
    fn the_other_refusals_keep_the_words_they_had() {
        for screen in [Screen::Install, Screen::Update] {
            let words = words_for(ErrorKind::TransactionChanged, &[], screen);
            assert_eq!(words.body, ErrorKind::TransactionChanged.plain_text());
            assert!(words.notice_lines && words.technical.is_empty());
            let locked = failure_words(
                &ErrorKind::DatabaseLocked,
                &[],
                3,
                screen,
                LockAge::LeftBehind,
            );
            assert_eq!(locked.body, locked_words(LockAge::LeftBehind).body);
            assert_eq!(locked.commands, [CHECK_LOCK_IN_USE, REMOVE_LOCK]);
        }
    }
}
