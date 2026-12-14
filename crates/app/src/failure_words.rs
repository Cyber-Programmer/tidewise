//! What a failed or short helper run says, the same on the install and update cards (WBS 6.5, manual check of 27 Nov).
//! Plain strings, no Slint.

use crate::reattach::LockAge;
use tidewise_helper_protocol::{Details, Downgrade, ErrorKind, Notice, Step, StopReason};
use tidewise_pacman::{Blocker, FailureKind, judge_failure};

/// A clean of the cache that stopped because pacman's lock appeared.
pub(crate) const CACHE_LOCK_APPEARED: &str = "Another program started using the package database, so Tidewise \
                                              stopped. Wait until it is done, then try again.";
/// Something was installed, updated or removed while the cache was being cleaned.
pub(crate) const CACHE_INSTALLED_CHANGED: &str =
    "Software was installed, updated or removed, so Tidewise stopped. Try again.";
/// More `CacheDir` folders than a clean takes.
pub(crate) const TOO_MANY_CACHE_FOLDERS: &str = "pacman is set to use more than 16 package cache folders, so Tidewise \
                                                won't clean them. Nothing was changed.";
/// pacman.conf says what a clean must keep, and it could not be followed.
pub(crate) const CLEAN_RULES_UNREADABLE: &str =
    "Tidewise couldn't read pacman's rules for cleaning the package cache. Nothing was removed.";
/// An unlink reported success and the second look did not confirm it (review 8.6 R-05).
pub(crate) fn unchecked_removals(count: u32) -> String {
    if count == 1 {
        "Tidewise couldn't check 1 removal, so that file may or may not be gone.".to_string()
    } else {
        format!("Tidewise couldn't check {count} removals, so those files may or may not be gone.")
    }
}

/// A journal folder that is a link, not a folder, or not root's alone to write to.
pub(crate) const JOURNAL_FOLDER_REFUSED: &str =
    "Tidewise won't clean the journal folder as it is. Nothing was removed.";
pub(crate) const JOURNAL_UNREADABLE: &str =
    "Tidewise couldn't read the system journal's files. Nothing was removed.";
pub(crate) const JOURNAL_NAME_TWICE: &str = "The same journal file is in two places, so Tidewise can't tell which one you reviewed. Nothing was removed.";
/// A cache folder that is a link, or not root's alone to write to.
pub(crate) const CACHE_FOLDER_REFUSED: &str =
    "Tidewise won't clean this package cache folder. Nothing was changed.";

/// A cache folder that is also a package repository's.
pub(crate) const CACHE_FOLDER_REPOSITORY: &str = "This package cache folder also holds a package repository, so \
                                                 Tidewise won't clean it. Nothing was changed.";

pub const DOWNLOAD_FAILED: &str = "Tidewise couldn't download the packages. Your connection may be slow or a mirror \
                                   may be down. Nothing was changed.";
const DOWNLOAD_CAUSE: &str =
    "Tidewise couldn't download the packages. Your connection may be slow or a mirror may be down.";
const NOTHING_CHANGED: &str = "Nothing was changed.";
/// An update's real run comes after the refreshed lists were moved in, and those did change: "no package", never "nothing".
const NO_PACKAGE_CHANGED: &str = "No package was changed.";
const SOME_CHANGED: &str =
    "Some changes were made before it stopped. Check Apps to see what is installed.";
const CHECK_APPS: &str = "Check Apps to see what is installed.";
/// Arch's documented fix for a keyring that is out of date. Shown to copy into a terminal, never run by Tidewise (golden
/// rule 4: Tidewise never runs `-Sy` on the real lists).
pub const KEYRING_FIX: &str = "sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su";
pub const REPORT: &str = "Report problems at github.com/Cyber-Programmer/tidewise/issues";
const VERSION_MISMATCH: &str =
    "Tidewise was updated while it was open. Close it and open it again. Nothing was changed.";
pub const UPDATE_RUNNING: &str = "Another update is still running (maybe one Tidewise started earlier). Wait for it to \
                                  finish, then check again.";
pub const NOTHING_INSTALLED: &str = "Nothing was installed.";
/// The helper could not protect the job (board M4ErrorStates, WBS 6.7b).
pub const CANNOT_PROTECT_JOB: &str = "Tidewise couldn't keep this job safe from a logout or restart, so it didn't \
    start it. Nothing was changed. Tidewise needs systemd running the computer, as Arch Linux has by default. Restart \
    the computer, then try again. If it happens again, report it.\nSee the troubleshooting guide: \
    /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise).";
/// The card of a job whose result is not known (board M4ErrorStates, WBS 6.7b): these words, then the
/// `CHECK_LOCK_IN_USE` Copy row, then `AFTER_UNKNOWN_RESULT`. `job` is "install" or "update". pacman can outlive the
/// helper (review 6.18 R-01), so nothing is claimed and a restart is advised against. Only a lock file that is gone
/// means pacman finished: `fuser` printing nothing means the file is still there with no holder, so pacman was cut off
/// (review 6.7b R-01).
pub fn unknown_result_words(job: &str) -> String {
    format!(
        "Tidewise couldn't tell whether the {job} finished. Don't restart your computer yet: pacman may still be \
         finishing, and stopping it halfway can leave a package half-written. Wait a few minutes. pacman has finished \
         when this says the file does not exist:"
    )
}
pub const AFTER_UNKNOWN_RESULT: &str = "If it prints numbers, wait longer. If it prints nothing, pacman was stopped \
    before it finished: don't restart yet, and see the troubleshooting guide.\nCheck Apps to see what is installed.\n\
    See the troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
    (github.com/Cyber-Programmer/tidewise).";
/// Where the longer help is (the package installs it, so it can be read with `more` on a text console).
pub const SEE_TROUBLESHOOTING: &str = "See the troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or \
                                       on Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise).";
/// `pkexec` ended with 127 (board M4ErrorStates, WBS 6.7b). A cancel, a wrong password and a locked account cannot be
/// told apart (decision 0016), so one card says all of it. 3 and 10 minutes are `pam_faillock`'s defaults.
pub const NOT_AUTHORISED: &str = "Tidewise didn't get permission to make this change. Nothing was changed. This happens \
    when the password window is closed or the password is wrong. On a standard Arch setup, 3 such tries in a row \
    (closing the window counts) lock the account that password belongs to for about 10 minutes, and its screen lock \
    refuses that password too. If that happened, wait about 10 minutes, then try again.\nSee the troubleshooting guide: \
    /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise).";
/// Nothing could ask for the password (board M4ErrorStates, WBS 6.7b).
pub const NO_POLKIT_AGENT: &str = "Tidewise couldn't ask for your password, because nothing in this desktop session \
    can show the password window. Nothing was changed. Log out and back in, then try again. If it happens again, your \
    desktop needs a polkit authentication agent.\nSee the troubleshooting guide: \
    /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise).";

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
    // The last part of the work the helper said it was starting.
    step: Option<Step>,
) -> FailureWords {
    let plain = |technical: Vec<String>, notice_lines: bool, body: &str| FailureWords {
        title: Title::Default,
        body: body.to_string(),
        technical,
        commands: Vec::new(),
        report: false,
        notice_lines,
    };
    match kind {
        ErrorKind::PacmanFailed(details) => pacman_words(details, notices, listed, screen),
        ErrorKind::HelperStopped(reason) => {
            helper_stop_words(*reason, notices, listed, screen, step)
        }
        ErrorKind::DatabaseLocked => {
            let words = locked_words(lock);
            FailureWords {
                commands: words.commands.iter().map(ToString::to_string).collect(),
                ..plain(Vec::new(), true, words.body)
            }
        }
        ErrorKind::DowngradeNotSupported(downgrade) => {
            let (title, body) = downgrade_words(downgrade);
            FailureWords {
                title: Title::Own(title),
                ..plain(Vec::new(), true, &body)
            }
        }
        ErrorKind::UnrecognisedOutput(details)
        | ErrorKind::UnsupportedDatabaseLocation(details) => {
            plain(text_lines(details.as_str()), true, kind.plain_text())
        }
        ErrorKind::VersionMismatch => plain(Vec::new(), true, VERSION_MISMATCH),
        other => {
            let body = match screen {
                Screen::Install => refusal_text(other),
                Screen::Update => crate::update_words::refusal_body(other),
            };
            plain(Vec::new(), true, body)
        }
    }
}

fn text_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// What the card may say changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Changes {
    /// Proven: pacman's own closing line, or the helper's counts.
    Nothing,
    /// The helper counted a package that is not installed or is gone, so something happened.
    Something,
    /// Neither says: nothing is claimed.
    Unknown,
}

/// `proven` is true where the words themselves prove that no package was touched (pacman's closing line says it stopped
/// before the first one, or the stop cannot come from the real run). A count of something changed beats it.
fn changes(notices: &[Notice], listed: usize, proven: bool) -> Changes {
    let something = notices.iter().any(|notice| match notice {
        // A removal job (no screen of its own yet) never lets the card claim that nothing changed.
        // The same for a clean of the cache.
        Notice::PackagesRemoved(_)
        | Notice::RemovalIncomplete(_)
        | Notice::RemovedNotListed(_)
        | Notice::FilesAlreadyGone(_)
        | Notice::FilesLeft(_)
        | Notice::FilesStillThere(_) => true,
        Notice::PackagesNotInstalled(_) => !nothing_installed(std::slice::from_ref(notice), listed),
        Notice::AuditEntryNotWritten | Notice::RemovalCheckSkipped => false,
    });
    let counted_none = notices
        .iter()
        .any(|notice| matches!(notice, Notice::PackagesNotInstalled(_)));
    if something {
        Changes::Something
    } else if proven || counted_none {
        Changes::Nothing
    } else {
        Changes::Unknown
    }
}

/// `lists_untouched`: nothing but a refresh of the lists was tried, which changes no list that matters.
fn changed_line(changes: Changes, screen: Screen, lists_untouched: bool) -> &'static str {
    match (changes, screen) {
        (Changes::Something, _) => SOME_CHANGED,
        (Changes::Unknown, _) => CHECK_APPS,
        (Changes::Nothing, Screen::Update) if !lists_untouched => NO_PACKAGE_CHANGED,
        (Changes::Nothing, _) => NOTHING_CHANGED,
    }
}

/// pacman's own failure, told apart by `judge_failure`; anything it is not sure of keeps the generic card.
fn pacman_words(
    details: &Details,
    notices: &[Notice],
    listed: usize,
    screen: Screen,
) -> FailureWords {
    let failure = judge_failure(details.as_str());
    let changes = changes(notices, listed, failure.before_changes);
    let line = changed_line(changes, screen, failure.during_sync);
    let mut words = FailureWords {
        title: Title::Default,
        body: String::new(),
        technical: text_lines(details.as_str()),
        commands: Vec::new(),
        report: false,
        notice_lines: changes == Changes::Something,
    };
    words.body = match failure.kind {
        FailureKind::DiskFull => {
            format!(
                "There isn't enough free disk space for this. {line} Free some space, then try again."
            )
        }
        FailureKind::FileConflict => format!(
            "A file this package wants to install is already on your computer. Tidewise doesn't overwrite files. \
             {line} The technical details name the file and the package that owns it, if any."
        ),
        FailureKind::KeyringOutdated => {
            words.commands = vec![KEYRING_FIX.to_string()];
            format!(
                "A package's signature couldn't be trusted, usually because your system's list of trusted keys is out \
                 of date. {line} Run this in a terminal, then try again in Tidewise:"
            )
        }
        FailureKind::DamagedDownload => format!(
            "The downloaded package was damaged, so pacman refused it. {line} The damaged file was removed. Please \
             try again."
        ),
        FailureKind::Download => format!("{DOWNLOAD_CAUSE} {line}"),
        // pacman registers the package it stopped on, and the helper counts it as installed: never "nothing".
        FailureKind::WriteFailed => {
            words.notice_lines = notices
                .iter()
                .any(|notice| matches!(notice, Notice::PackagesRemoved(_)));
            write_failed(screen)
        }
        FailureKind::Other => {
            words.title = Title::Ended;
            words.notice_lines = true;
            // pacman may have stopped halfway, or after installing: claim neither.
            format!(
                "{}\n{CHECK_APPS}",
                ErrorKind::PacmanFailed(details.clone()).plain_text()
            )
        }
    };
    words
}

fn write_failed(screen: Screen) -> String {
    let first = "A file couldn't be written to disk, most often because the disk is full. pacman stopped part way, so a \
                 package may be marked as installed although some of its files are missing.";
    match screen {
        Screen::Install => format!(
            "{first} Free some space, then see the troubleshooting guide (a half-written package). \
             {CHECK_APPS}\n{SEE_TROUBLESHOOTING}"
        ),
        Screen::Update => format!(
            "{first} Don't restart your computer yet: a half-written system package can stop it from starting. Free \
             some space, then update again in Tidewise, then reinstall the package the technical details name (sudo \
             pacman -S <name>). {CHECK_APPS}\n{SEE_TROUBLESHOOTING}"
        ),
    }
}

/// What happened, for the stops that end a running pacman.
fn stop_cause(reason: StopReason) -> &'static str {
    match reason {
        StopReason::TimedOut => "pacman took too long and was stopped.",
        StopReason::KilledBySignal => "pacman was stopped before it finished.",
        StopReason::SilentExit(_) => "pacman stopped without saying why.",
        _ => "Tidewise lost track of pacman's output.",
    }
}

/// A stop of the helper's own: its code and old sentence under the technical details, and words that claim only what its
/// code proves.
fn helper_stop_words(
    reason: StopReason,
    notices: &[Notice],
    listed: usize,
    screen: Screen,
    step: Option<Step>,
) -> FailureWords {
    use StopReason::*;
    // The private sync comes before everything that changes the system: a stop there proves nothing changed.
    let getting_lists = step == Some(Step::GettingLists);
    let changes = changes(
        notices,
        listed,
        getting_lists || !reason.may_follow_the_real_run(),
    );
    // At that step the real lists have not been touched either: "nothing", on both screens.
    let line = changed_line(changes, screen, getting_lists);
    let (body, report) = match reason {
        InstalledListUnreadable | UpdatesListUnreadable | ProtectedSetUnreadable => (
            format!("Tidewise couldn't read pacman's answer. {line} Please try again."),
            false,
        ),
        ListsFolderUnusable | ListUntrusted | ListsNotCopied => (
            format!(
                "Tidewise couldn't prepare the refreshed package lists. {line} Please try again. If it happens \
                 again, restart the computer."
            ),
            false,
        ),
        CheckFolderUnexpected => (
            "Tidewise's own folder for this check wasn't as expected, so it stopped. Nothing was changed. Please try \
             again. If it happens again, restart the computer."
                .to_string(),
            false,
        ),
        PrivateLockLeft => (
            "An earlier update was interrupted and left a lock in Tidewise's own copy of the package lists. Nothing \
             was changed. Please restart the computer, then try again."
                .to_string(),
            false,
        ),
        // A clean of the package cache; it has no screen until batch D.
        LockAppeared => (CACHE_LOCK_APPEARED.to_string(), false),
        InstalledListChanged => (CACHE_INSTALLED_CHANGED.to_string(), false),
        CacheFolderLinked | CacheFolderUnusable => (CACHE_FOLDER_REFUSED.to_string(), false),
        JournalFolderLinked | JournalFolderUnusable => (JOURNAL_FOLDER_REFUSED.to_string(), false),
        JournalUnreadable => (JOURNAL_UNREADABLE.to_string(), false),
        JournalNameInTwoFolders => (JOURNAL_NAME_TWICE.to_string(), false),
        CacheFolderHoldsRepository => (CACHE_FOLDER_REPOSITORY.to_string(), false),
        TooManyCacheFolders => (TOO_MANY_CACHE_FOLDERS.to_string(), false),
        CleanRulesUnreadable => (CLEAN_RULES_UNREADABLE.to_string(), false),
        // Found by `check_signatures` before anything is staged: the lists are as they were.
        RepositoryStoppedSigning => (
            "A repository stopped signing its package list, so the refreshed list was not used. Nothing was changed."
                .to_string(),
            false,
        ),
        OutputTooLong | DryRunUnreadable | DetailsUnreadable | VersionUnreadable | VersionsNotCompared => (
            format!("This looks like a problem in Tidewise. {line} Please report it."),
            true,
        ),
        // Looked at before any job starts: nothing ran, on both cards.
        JobFolderUnusable => (
            "Tidewise's helper couldn't prepare its working folder. Nothing was changed. Please restart the computer, \
             then try again."
                .to_string(),
            false,
        ),
        // Every command uses the work folder: the words follow the counts, like the stops of a running pacman.
        WorkFolderUnusable => (
            format!(
                "Tidewise's helper couldn't prepare its working folder. {line} Please restart the computer, then try \
                 again."
            ),
            false,
        ),
        // While the lists are fetched (VM 2.4, WBS 6.29). A killed or abandoned pacman can leave the private lock, which
        // refuses the next try until a restart. The private sync has no time limit; if one ever ended it, that is a kill.
        TimedOut | KilledBySignal | OutputNotRead if getting_lists && changes == Changes::Nothing => (
            format!("{} {line} Restart the computer, then try again.", stop_cause(reason)),
            false,
        ),
        // pacman ended by itself, which releases its lock.
        SilentExit(_) if getting_lists && changes == Changes::Nothing => (
            format!(
                "{} {line} Please try again. If it happens again, restart the computer.",
                stop_cause(reason)
            ),
            false,
        ),
        // A pacman killed while it unpacks leaves files that no count can see: never "nothing" (review 6.7a R-02).
        TimedOut | KilledBySignal | SilentExit(_) | OutputNotRead => {
            (format!("{} {CHECK_APPS}", stop_cause(reason)), false)
        }
        PacmanNotStarted | CommandNotBuilt => (
            format!("Tidewise's helper couldn't run pacman. {line} If this keeps happening, reinstall Tidewise."),
            false,
        ),
    };
    FailureWords {
        title: Title::Default,
        body,
        technical: vec![format!(
            "Helper code: {} \u{2014} {}",
            reason.code(),
            reason.technical_text()
        )],
        commands: Vec::new(),
        report,
        notice_lines: changes == Changes::Something,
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

    /// WBS 6.7b: every card that points to the guide writes the same line.
    #[test]
    fn the_guide_line_is_the_same_wherever_it_is_written() {
        for words in [
            NOT_AUTHORISED,
            NO_POLKIT_AGENT,
            CANNOT_PROTECT_JOB,
            AFTER_UNKNOWN_RESULT,
            crate::reattach_view::busy_words(crate::reattach::Busy::StoppedReporting).body,
        ] {
            assert!(words.ends_with(SEE_TROUBLESHOOTING), "{words}");
        }
    }

    /// WBS 6.7b: `docs/troubleshooting.md` is installed with the package and read on a text console. Every command in it
    /// is one of these, the cards' own word for word, and none of them gets round a locked account.
    #[test]
    fn the_troubleshooting_guide_gives_the_cards_commands_and_no_others() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/troubleshooting.md");
        let guide = std::fs::read_to_string(path).unwrap_or_default();
        let mut commands = Vec::new();
        let mut inside = false;
        for line in guide.lines() {
            if line.starts_with("```") {
                inside = !inside;
            } else if inside {
                commands.push(line);
            }
        }
        let allowed = [
            CHECK_LOCK_IN_USE,
            REMOVE_LOCK,
            KEYRING_FIX,
            "sudo pacman -S <name>",
            "sudo pacman -Syu",
            "sudo systemctl reboot",
        ];
        for command in allowed {
            assert!(commands.contains(&command), "missing: {command}");
        }
        for command in &commands {
            assert!(allowed.contains(command), "not a card's command: {command}");
        }
        assert!(write_failed(Screen::Update).contains("sudo pacman -S <name>"));
        for words in [
            "Ctrl+Alt+F2",
            "says the file does not exist",
            // Review 6.7b R-01: no output means pacman was cut off.
            "If it prints nothing, pacman was stopped before it finished. **Do not restart yet.**",
            // Review 6.7b R-03: the cards that name the guide find their case in it.
            "## Tidewise couldn't tell whether a job finished, or its job stopped reporting",
            "## Tidewise couldn't ask for your password",
            "## Tidewise couldn't keep a job safe from a logout or restart",
            "After 3 failed tries (a closed password window counts), the account that password belongs to is locked \
             for about 10 minutes. During that time even the right password is refused, in Tidewise and on its screen \
             lock. Wait, then try again. These are Arch's default settings; yours may differ (/etc/security/faillock.conf). Restarting the computer also \
             clears the count.",
            // `less` is not in a base install; `more` is (the human's decision after the VM check).
            "read it with `more`",
        ] {
            assert!(guide.contains(words), "missing: {words}");
        }
        assert!(!guide.contains("--reset"));
        assert!(!guide.contains("`less`") && !guide.contains("`cat`"));
        // Review 6.7b R-02: a refused restart must never be forced; systemctl's own message suggests `-i`.
        assert!(guide.contains("Never add `-i` or `--force`"));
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
        failure_words(&kind, notices, 3, screen, LockAge::Absent, None)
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
                "{first} Free some space, then see the troubleshooting guide (a half-written package). Check Apps to see what is installed.\nSee the troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise)."
            )
        );
        let update = pacman(DISK_AFTER, &[], Screen::Update);
        assert_eq!(
            update.body,
            format!(
                "{first} Don't restart your computer yet: a half-written system package can stop it from starting. Free some space, then update again in Tidewise, then reinstall the package the technical details name (sudo pacman -S <name>). Check Apps to see what is installed.\nSee the troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise)."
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
    fn the_cache_cleans_stops_have_their_words() {
        let folder = "Tidewise won't clean this package cache folder. Nothing was changed.";
        for screen in [Screen::Install, Screen::Update] {
            assert_eq!(
                stopped(StopReason::LockAppeared, &[], screen).body,
                "Another program started using the package database, so Tidewise stopped. Wait until it is done, \
                 then try again."
            );
            for reason in [
                StopReason::CacheFolderLinked,
                StopReason::CacheFolderUnusable,
            ] {
                assert_eq!(stopped(reason, &[], screen).body, folder, "{reason:?}");
            }
            assert_eq!(
                stopped(StopReason::TooManyCacheFolders, &[], screen).body,
                "pacman is set to use more than 16 package cache folders, so Tidewise won't clean them. Nothing was \
                 changed."
            );
            assert_eq!(
                stopped(StopReason::InstalledListChanged, &[], screen).body,
                "Software was installed, updated or removed, so Tidewise stopped. Try again."
            );
            assert_eq!(
                stopped(StopReason::CleanRulesUnreadable, &[], screen).body,
                "Tidewise couldn't read pacman's rules for cleaning the package cache. Nothing was removed."
            );
        }
    }

    /// A card that would say nothing changed must not say so beside a clean's counts.
    #[test]
    fn a_cache_notice_means_something_changed() {
        for notice in [
            Notice::FilesAlreadyGone(1),
            Notice::FilesLeft(1),
            Notice::FilesStillThere(1),
        ] {
            let card = pacman("error: x", &[notice], Screen::Install);
            assert!(card.notice_lines, "{notice:?}");
            assert!(
                !card.body.contains("Nothing was"),
                "{notice:?}: {}",
                card.body
            );
        }
    }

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
        let working_cause = "Tidewise's helper couldn't prepare its working folder.";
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
                // Before any job: proven. The work folder is used by every command, so it follows the counts (R-01).
                (JobFolderUnusable, working.to_string(), false),
                (
                    WorkFolderUnusable,
                    format!(
                        "{working_cause} {CHECK_APPS} Please restart the computer, then try again."
                    ),
                    false,
                ),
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
    fn a_stop_of_a_running_pacman_never_says_nothing_and_a_count_cannot_change_that() {
        // R-02: a pacman killed while it unpacks leaves files that no count can see.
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
            for notices in [
                vec![],
                vec![Notice::PackagesNotInstalled(3)],
                vec![Notice::PackagesRemoved(1)],
                vec![Notice::PackagesNotInstalled(1)],
            ] {
                for screen in [Screen::Install, Screen::Update] {
                    let words = stopped(reason, &notices, screen);
                    assert_eq!(
                        words.body,
                        format!("{cause} {CHECK_APPS}"),
                        "{reason:?} {notices:?}"
                    );
                    // The counts still add their lines when something happened.
                    let something = notices.iter().any(|n| {
                        matches!(
                            n,
                            Notice::PackagesRemoved(_) | Notice::PackagesNotInstalled(1)
                        )
                    });
                    assert_eq!(words.notice_lines, something, "{reason:?} {notices:?}");
                }
            }
        }
        // pacman that never started could not have changed anything the counts show: they may still prove it.
        let nothing = [Notice::PackagesNotInstalled(3)];
        assert_eq!(
            stopped(StopReason::PacmanNotStarted, &nothing, Screen::Install).body,
            format!(
                "Tidewise's helper couldn't run pacman. {NOTHING} If this keeps happening, reinstall Tidewise."
            )
        );
    }

    /// VM 2.4 (WBS 6.29): a stop while the helper was still getting its own copy of the lists came before any real run,
    /// so nothing changed. Where pacman's private lock can be left behind, a second try would be refused: restart first.
    /// A pacman that exited by itself released it.
    #[test]
    fn a_stop_while_getting_the_lists_says_nothing_changed_and_what_to_do() {
        const RESTART: &str = "Nothing was changed. Restart the computer, then try again.";
        const AGAIN: &str =
            "Nothing was changed. Please try again. If it happens again, restart the computer.";
        for (reason, cause, rest) in [
            (
                StopReason::TimedOut,
                "pacman took too long and was stopped.",
                RESTART,
            ),
            (
                StopReason::KilledBySignal,
                "pacman was stopped before it finished.",
                RESTART,
            ),
            (
                StopReason::OutputNotRead,
                "Tidewise lost track of pacman's output.",
                RESTART,
            ),
            (
                StopReason::SilentExit(1),
                "pacman stopped without saying why.",
                AGAIN,
            ),
        ] {
            for screen in [Screen::Install, Screen::Update] {
                let at = |notices: &[Notice], step| {
                    let kind = ErrorKind::HelperStopped(reason);
                    failure_words(&kind, notices, 3, screen, LockAge::Absent, step)
                };
                let words = at(&[], Some(Step::GettingLists));
                assert_eq!(words.body, format!("{cause} {rest}"), "{screen:?}");
                assert_eq!(words.title, Title::Default);
                assert!(!words.report && words.commands.is_empty());
                for step in [
                    None,
                    Some(Step::ReadingDetails),
                    Some(Step::CheckingChoices),
                    Some(Step::CheckingAgain),
                    Some(Step::VerifyingDownloads),
                ] {
                    let words = at(&[], step);
                    assert_eq!(words.body, format!("{cause} {CHECK_APPS}"), "{step:?}");
                }
                // A count of something changed beats the step.
                let words = at(&[Notice::PackagesRemoved(1)], Some(Step::GettingLists));
                assert_eq!(words.body, format!("{cause} {CHECK_APPS}"));
            }
        }
    }

    /// R-01: the work folder is used by every command, the `-D` step after a real run included, so its words follow the
    /// stage and the counts like the others. The job folder is only looked at before any job starts.
    #[test]
    fn the_work_folder_follows_the_counts_and_the_job_folder_is_before_any_job() {
        let cause = "Tidewise's helper couldn't prepare its working folder.";
        let restart = "Please restart the computer, then try again.";
        let nothing = [Notice::PackagesNotInstalled(3)];
        for screen in [Screen::Install, Screen::Update] {
            let proven = match screen {
                Screen::Install => NOTHING,
                Screen::Update => NO_PACKAGE,
            };
            let work =
                |notices: &[Notice]| stopped(StopReason::WorkFolderUnusable, notices, screen);
            assert_eq!(work(&[]).body, format!("{cause} {CHECK_APPS} {restart}"));
            assert_eq!(work(&nothing).body, format!("{cause} {proven} {restart}"));
            assert_eq!(
                work(&[Notice::PackagesRemoved(1)]).body,
                format!("{cause} {SOME} {restart}")
            );
            // Before any job: nothing ran, on both cards.
            assert_eq!(
                stopped(StopReason::JobFolderUnusable, &[], screen).body,
                format!("{cause} Nothing was changed. {restart}")
            );
        }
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
                None,
            );
            assert_eq!(locked.body, locked_words(LockAge::LeftBehind).body);
            assert_eq!(locked.commands, [CHECK_LOCK_IN_USE, REMOVE_LOCK]);
        }
    }
}
