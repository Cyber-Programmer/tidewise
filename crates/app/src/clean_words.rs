//! The cards for a clean of the package cache that this app did not see start (WBS 8.1, decision 0022). They are shown on
//! the Cleaner screen. No Slint types.

use tidewise_helper_protocol::{
    ErrorKind, FolderProblem, Freed, Notice, Outcome, SkippedFolder, StopReason,
};

use crate::failure_words::{
    CACHE_FOLDER_REFUSED, CACHE_FOLDER_REPOSITORY, CACHE_INSTALLED_CHANGED, CACHE_LOCK_APPEARED,
    CLEAN_RULES_UNREADABLE, TOO_MANY_CACHE_FOLDERS, unchecked_removals,
};
use crate::job_view::JobCard;
use crate::reattach::{Over, Watching};
use crate::reattach_view::{
    finished_body, finished_title, local_time, ran_while_closed, still_running,
};
use crate::remove_view::{CardView, Primary};
use crate::size_text::format_size;

/// What is true of a clean whose end nobody saw. The Cleaner's own unknown-result card says it too (WBS 8.10).
pub const UNKNOWN_CLEAN_END: &str =
    "How it ended is not known. Some old package files may have been removed.";

/// The card of a clean that is running. The helper reports no progress for it, so the bar only moves.
pub fn running_card(watching: &Watching) -> JobCard {
    JobCard {
        title: "Cleaning old package files".to_string(),
        body: still_running(&watching.action, &local_time(watching.id.started_at)),
        hint: "You can close this window; the clean-up carries on.".to_string(),
        indeterminate: true,
        ..JobCard::default()
    }
}

/// The card of a clean that is over.
pub fn over_card(over: &Over) -> CardView {
    let started = local_time(over.id.started_at);
    let ended = over.finished_at.map(local_time);
    let done = over.outcome == Some(Outcome::Ok);
    // Review 8.1 R-06: the words follow what actually went. An `ok` clean can have removed nothing.
    // A removed name says that something went, even where no count does (review 8.6 R-05).
    let nothing_went = over.freed.is_some_and(went_nowhere) && over.removed_files.is_empty();
    let unchecked = over
        .notices
        .iter()
        .any(|notice| matches!(notice, Notice::FilesStillThere(_)));
    let left = over
        .notices
        .iter()
        .any(|notice| matches!(notice, Notice::FilesLeft(_)));
    let done = done && !(nothing_went && (left || unchecked));
    let mut card = CardView {
        title: if done {
            finished_title(&over.action, &started)
        } else {
            format!(
                "Tidewise couldn't finish the old package file clean-up you started at {started}"
            )
        },
        notes: over
            .notices
            .iter()
            .map(|notice| match notice {
                Notice::FilesStillThere(count) => unchecked_removals(*count),
                other => other.plain_text(),
            })
            .chain(over.skipped_folders.iter().map(skipped_line))
            .collect(),
        primary: Some((Primary::BackToCleanUp, "Back to Clean up".to_string())),
        ..CardView::default()
    };
    if over.while_closed {
        card.body.push(match (done, &ended) {
            (true, Some(ended)) if !nothing_went => finished_body(&over.action, ended),
            _ => ran_while_closed(&over.action, &started, ended.as_deref()),
        });
    }
    match &over.outcome {
        Some(Outcome::Ok) => {}
        Some(Outcome::Error(kind)) => {
            card.body.push(why(kind, over.freed.is_some()).to_string());
            if let ErrorKind::HelperStopped(reason) = kind {
                card.technical.push(reason.technical_text());
            }
        }
        None => card.body.push(UNKNOWN_CLEAN_END.to_string()),
    }
    if let Some(freed) = over.freed {
        card.body.extend(freed_lines(
            freed,
            !over.removed_files.is_empty(),
            unchecked,
        ));
    }
    card.technical.extend(over.lines.iter().cloned());
    if !over.removed_files.is_empty() {
        card.technical.push("Removed files:".to_string());
        card.technical.extend(over.removed_files.iter().cloned());
    }
    card
}

/// Why the clean did not finish. Only a clean that got to its removals says what it freed; every other refusal came
/// before the first one.
fn why(kind: &ErrorKind, removing: bool) -> &'static str {
    match kind {
        ErrorKind::HelperStopped(StopReason::LockAppeared) => CACHE_LOCK_APPEARED,
        ErrorKind::HelperStopped(StopReason::InstalledListChanged) => CACHE_INSTALLED_CHANGED,
        ErrorKind::HelperStopped(
            StopReason::CacheFolderLinked | StopReason::CacheFolderUnusable,
        ) => CACHE_FOLDER_REFUSED,
        ErrorKind::HelperStopped(StopReason::CacheFolderHoldsRepository) => CACHE_FOLDER_REPOSITORY,
        ErrorKind::HelperStopped(StopReason::TooManyCacheFolders) => TOO_MANY_CACHE_FOLDERS,
        ErrorKind::HelperStopped(StopReason::CleanRulesUnreadable) => CLEAN_RULES_UNREADABLE,
        ErrorKind::HelperStopped(StopReason::InstalledListUnreadable) => {
            "Tidewise couldn't read pacman's answer. Nothing was removed."
        }
        ErrorKind::TransactionChanged => "The list changed since you looked. Nothing was removed.",
        ErrorKind::DatabaseLocked => {
            "Another program was using the package database. Nothing was removed."
        }
        _ if removing => "Tidewise couldn't finish cleaning the package cache.",
        _ => "Tidewise couldn't clean the package cache. Nothing was removed.",
    }
}

/// A cache folder the clean left out, and why.
fn skipped_line(folder: &SkippedFolder) -> String {
    let why = match folder.reason {
        FolderProblem::Linked => "it is a link, or is inside one",
        FolderProblem::Unusable => "it must be a folder that only root can change",
        FolderProblem::HoldsRepository => "it holds a package repository",
    };
    format!("Tidewise didn't clean {}: {why}.", folder.path)
}

/// Not one file was removed, not even a signature or a linked copy.
fn went_nowhere(freed: Freed) -> bool {
    freed.files == 0 && freed.linked_files == 0 && freed.bytes == 0
}

/// What was freed. A file with another link is removed without freeing its space, and is said apart. `named` is true
/// when the helper named a removed file, `unchecked` when a removal could not be checked: then never "nothing".
fn freed_lines(freed: Freed, named: bool, unchecked: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let size = format_size(freed.bytes);
    match freed.files {
        0 if went_nowhere(freed) && named => lines
            .push("Only leftover signature files were removed, which freed no space.".to_string()),
        0 if went_nowhere(freed) && unchecked => {}
        0 if went_nowhere(freed) => lines.push("Nothing was removed.".to_string()),
        0 if freed.linked_files == 0 => lines.push(format!(
            "Leftover signature files were removed, freeing {size}."
        )),
        0 => {}
        1 => lines.push(format!("1 package file was removed, freeing {size}.")),
        files => lines.push(format!(
            "{files} package files were removed, freeing {size}."
        )),
    }
    match freed.linked_files {
        0 => {}
        1 => lines.push(
            "1 package file was removed without freeing space, because another copy of it is still linked."
                .to_string(),
        ),
        files => lines.push(format!(
            "{files} package files were removed without freeing space, because another copy of each is still linked."
        )),
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean_model::CleanModel;
    use crate::reattach::{Answer, Busy, Press, Reattached, Screen, next};
    use crate::reattach_view::{finished_body, local_time, still_running};
    use crate::remove_view::Primary;
    use tidewise_helper_protocol::{
        Action, CleanPackageCache, ErrorKind, Freed, JobStatus, Notice, Outcome, STATUS_FORMAT,
        StopReason,
    };

    const STARTED: u64 = 1_796_046_180;
    const ENDED: u64 = STARTED + 60;

    fn status(outcome: Option<Outcome>, freed: Option<Freed>, notices: Vec<Notice>) -> JobStatus {
        JobStatus {
            format: STATUS_FORMAT,
            helper_pid: 70,
            caller_uid: Some(1000),
            started_at: STARTED,
            finished_at: outcome.is_some().then_some(ENDED),
            action: Action::CleanPackageCache(CleanPackageCache {
                keep: 3,
                old_versions: vec!["a-1-1-any.pkg.tar.zst".to_string()],
                removed_apps: Vec::new(),
            }),
            progress: None,
            step: None,
            activity: None,
            notices,
            lines: Vec::new(),
            outcome,
            freed,
            removed_files: Vec::new(),
            skipped_folders: Vec::new(),
        }
    }

    fn freed(files: u32, bytes: u64, linked_files: u32) -> Option<Freed> {
        Some(Freed {
            files,
            bytes,
            linked_files,
        })
    }

    fn found(status: JobStatus) -> Reattached {
        let boxed = Box::new(status);
        let answer = if boxed.outcome.is_some() {
            Answer::Ended(boxed)
        } else {
            Answer::Unknown(boxed)
        };
        next(None, answer, "0").now.unwrap()
    }

    fn card(status: JobStatus) -> CardView {
        match found(status) {
            Reattached::Over(over) => over_card(&over),
            other => panic!("not over: {other:?}"),
        }
    }

    fn times() -> (String, String) {
        (local_time(STARTED), local_time(ENDED))
    }

    fn ok(freed: Option<Freed>) -> CardView {
        card(status(Some(Outcome::Ok), freed, Vec::new()))
    }

    fn failed(kind: ErrorKind, freed: Option<Freed>) -> CardView {
        card(status(Some(Outcome::Error(kind)), freed, Vec::new()))
    }

    fn stopped(reason: StopReason, freed: Option<Freed>) -> CardView {
        failed(ErrorKind::HelperStopped(reason), freed)
    }

    fn ran(job: &str) -> String {
        let (started, ended) = times();
        format!("The {job} you started at {started} ended at {ended}, while Tidewise was closed.")
    }

    #[test]
    fn a_finished_clean_says_what_was_freed() {
        let (started, ended) = times();
        assert_eq!(
            ok(freed(12, 84_200_000, 0)),
            CardView {
                title: format!("The old package file clean-up you started at {started} finished"),
                body: vec![
                    format!("The package cache was cleaned at {ended}, while Tidewise was closed."),
                    "12 package files were removed, freeing 84.2 MB.".to_string(),
                ],
                primary: Some((Primary::BackToCleanUp, "Back to Clean up".to_string())),
                ..CardView::default()
            }
        );
    }

    #[test]
    fn what_was_freed_is_said_for_none_one_and_linked_files() {
        let after = |freed| ok(freed).body[1..].to_vec();
        assert_eq!(after(freed(0, 0, 0)), ["Nothing was removed."]);
        // Only signatures whose package files an earlier clean had taken.
        assert_eq!(
            after(freed(0, 4096, 0)),
            ["Leftover signature files were removed, freeing 4 kB."]
        );
        assert_eq!(
            after(freed(1, 4096, 0)),
            ["1 package file was removed, freeing 4 kB."]
        );
        assert_eq!(
            after(freed(0, 0, 1)),
            [
                "1 package file was removed without freeing space, because another copy of it is still linked."
            ]
        );
        assert_eq!(
            after(freed(2, 2_000_000, 3)),
            [
                "2 package files were removed, freeing 2.0 MB.",
                "3 package files were removed without freeing space, because another copy of each is still linked.",
            ]
        );
    }

    /// Review 8.1 R-06: a read-only cache ends `ok` with everything left. The card must not say it was cleaned.
    #[test]
    fn a_clean_that_removed_nothing_never_says_cleaned() {
        let (started, _) = times();
        let title = format!(
            "Tidewise couldn't finish the old package file clean-up you started at {started}"
        );
        let left = vec![Notice::FilesLeft(3)];
        let kept = card(status(Some(Outcome::Ok), freed(0, 0, 0), left));
        assert_eq!(kept.title, title);
        assert_eq!(kept.body[1..], ["Nothing was removed."]);
        assert!(!kept.body[0].contains("cleaned"), "{}", kept.body[0]);
        // Another program had removed them all: nothing failed, and Tidewise still removed nothing.
        let gone = vec![Notice::FilesAlreadyGone(3)];
        let card = card(status(Some(Outcome::Ok), freed(0, 0, 0), gone));
        assert_ne!(card.title, title);
        assert_eq!(card.body[1..], ["Nothing was removed."]);
        assert!(!card.body[0].contains("cleaned"), "{}", card.body[0]);
    }

    /// Review 8.6 R-05: an unlink that succeeded and could not be checked is not "nothing".
    #[test]
    fn removals_that_could_not_be_checked_are_counted_never_called_nothing() {
        let (started, _) = times();
        let unchecked = vec![Notice::FilesStillThere(3)];
        let card = card(status(Some(Outcome::Ok), freed(0, 0, 0), unchecked));
        assert_eq!(
            card.title,
            format!(
                "Tidewise couldn't finish the old package file clean-up you started at {started}"
            )
        );
        assert_eq!(card.body.len(), 1, "{:?}", card.body);
        assert!(!card.body[0].contains("cleaned"), "{}", card.body[0]);
        assert_eq!(
            card.notes,
            ["Tidewise couldn't check 3 removals, so those files may or may not be gone."]
        );
    }

    /// Review 8.6 R-05: a signature with another link frees nothing and is in no count, only in the names.
    #[test]
    fn a_removed_name_alone_is_not_nothing() {
        let mut status = status(Some(Outcome::Ok), freed(0, 0, 0), Vec::new());
        status.removed_files = vec!["b-1-1-any.pkg.tar.zst.sig".to_string()];
        assert_eq!(
            card(status).body[1..],
            ["Only leftover signature files were removed, which freed no space."]
        );
    }

    /// Review 8.1 R-07 and R-08: the folders left out are named on the card, the removed files under technical details.
    #[test]
    fn a_clean_names_the_folders_it_skipped_and_keeps_the_removed_names() {
        let mut status = status(Some(Outcome::Ok), freed(2, 4096, 0), Vec::new());
        status.skipped_folders = vec![
            SkippedFolder {
                path: "/srv/a/".to_string(),
                reason: FolderProblem::Linked,
            },
            SkippedFolder {
                path: "/srv/b".to_string(),
                reason: FolderProblem::Unusable,
            },
        ];
        status.removed_files = vec![
            "a-1-1-any.pkg.tar.zst".to_string(),
            "b-1-1-any.pkg.tar.zst.sig".to_string(),
        ];
        let card = card(status);
        assert_eq!(
            card.notes,
            [
                "Tidewise didn't clean /srv/a/: it is a link, or is inside one.",
                "Tidewise didn't clean /srv/b: it must be a folder that only root can change.",
            ]
        );
        assert_eq!(
            card.technical,
            [
                "Removed files:",
                "a-1-1-any.pkg.tar.zst",
                "b-1-1-any.pkg.tar.zst.sig",
            ]
        );
    }

    #[test]
    fn a_clean_says_why_a_repository_folder_was_left() {
        let mut status = status(Some(Outcome::Ok), freed(1, 4096, 0), Vec::new());
        status.skipped_folders = vec![SkippedFolder {
            path: "/srv/repo/".to_string(),
            reason: FolderProblem::HoldsRepository,
        }];
        assert_eq!(
            card(status).notes,
            ["Tidewise didn't clean /srv/repo/: it holds a package repository."]
        );
        assert_eq!(
            stopped(StopReason::CacheFolderHoldsRepository, None).body[1],
            "This package cache folder also holds a package repository, so Tidewise won't clean it. Nothing was changed."
        );
    }

    #[test]
    fn a_clean_says_its_notices() {
        let notices = vec![
            Notice::FilesAlreadyGone(2),
            Notice::FilesLeft(1),
            Notice::FilesStillThere(1),
        ];
        let card = card(status(Some(Outcome::Ok), freed(1, 4096, 0), notices));
        assert_eq!(
            card.notes,
            [
                "2 files had already been removed.",
                "1 file was left alone because it could not be removed safely.",
                "Tidewise couldn't check 1 removal, so that file may or may not be gone.",
            ]
        );
    }

    #[test]
    fn a_clean_that_a_lock_stopped_says_how_far_it_got() {
        let card = stopped(StopReason::LockAppeared, freed(3, 2_000_000, 0));
        let (started, _) = times();
        assert_eq!(
            card.title,
            format!(
                "Tidewise couldn't finish the old package file clean-up you started at {started}"
            )
        );
        assert_eq!(
            card.body,
            [
                ran("old package file clean-up"),
                "Another program started using the package database, so Tidewise stopped. Wait until it is done, then try again.".to_string(),
                "3 package files were removed, freeing 2.0 MB.".to_string(),
            ]
        );
        assert_eq!(card.technical, [StopReason::LockAppeared.technical_text()]);
    }

    #[test]
    fn a_clean_stopped_by_a_change_of_software_says_so() {
        let card = stopped(StopReason::InstalledListChanged, freed(3, 2_000_000, 0));
        assert_eq!(
            card.body[1..],
            [
                "Software was installed, updated or removed, so Tidewise stopped. Try again.",
                "3 package files were removed, freeing 2.0 MB.",
            ]
        );
    }

    #[test]
    fn a_refused_clean_says_nothing_was_removed_and_why() {
        let folder = "Tidewise won't clean this package cache folder. Nothing was changed.";
        for (card, words) in [
            (stopped(StopReason::CacheFolderLinked, None), folder),
            (stopped(StopReason::CacheFolderUnusable, None), folder),
            (
                stopped(StopReason::TooManyCacheFolders, None),
                "pacman is set to use more than 16 package cache folders, so Tidewise won't clean them. Nothing was changed.",
            ),
            (
                stopped(StopReason::CleanRulesUnreadable, None),
                "Tidewise couldn't read pacman's rules for cleaning the package cache. Nothing was removed.",
            ),
            (
                stopped(StopReason::InstalledListUnreadable, None),
                "Tidewise couldn't read pacman's answer. Nothing was removed.",
            ),
            (
                failed(ErrorKind::TransactionChanged, None),
                "The list changed since you looked. Nothing was removed.",
            ),
            (
                failed(ErrorKind::DatabaseLocked, None),
                "Another program was using the package database. Nothing was removed.",
            ),
            (
                stopped(StopReason::JobFolderUnusable, None),
                "Tidewise couldn't clean the package cache. Nothing was removed.",
            ),
        ] {
            assert_eq!(
                card.body,
                [ran("old package file clean-up"), words.to_string()]
            );
            assert_eq!(
                card.primary.map(|(which, _)| which),
                Some(Primary::BackToCleanUp)
            );
        }
    }

    #[test]
    fn a_clean_with_no_result_claims_only_what_is_known() {
        let card = card(status(None, None, Vec::new()));
        let (started, _) = times();
        assert_eq!(
            card.title,
            format!(
                "Tidewise couldn't finish the old package file clean-up you started at {started}"
            )
        );
        assert_eq!(
            card.body,
            [
                format!(
                    "The old package file clean-up you started at {started} ran while Tidewise was closed."
                ),
                "How it ended is not known. Some old package files may have been removed."
                    .to_string(),
            ]
        );
    }

    #[test]
    fn a_running_clean_is_shown_on_clean_up_in_its_own_words() {
        let watched = next(
            None,
            Answer::Watch(Box::new(status(None, None, Vec::new()))),
            "0",
        )
        .now
        .unwrap();
        assert_eq!(watched.screen(), Screen::Clean);
        let mut model = CleanModel::default();
        assert!(model.show_reattached(watched.clone()));
        let running = running(&model);
        assert_eq!(running.title, "Cleaning old package files");
        assert_eq!(
            running.summary,
            still_running(&status(None, None, Vec::new()).action, &local_time(STARTED))
        );
        assert_eq!(
            running.hint,
            "You can close this window; the clean-up carries on."
        );
        assert!(running.indeterminate && running.stages.is_empty());
    }

    #[test]
    fn a_finished_clean_is_shown_on_clean_up_and_only_closed() {
        let over = found(status(Some(Outcome::Ok), freed(1, 4096, 0), Vec::new()));
        assert_eq!(over.screen(), Screen::Clean);
        assert_eq!(over.press(), Press::Close);
        let mut model = CleanModel::default();
        assert!(model.show_reattached(over));
        assert!(card_of(&model).body[1].starts_with("1 package file was removed"));
    }

    /// The Apps screen has no busy cards.
    #[test]
    fn a_clean_that_stopped_reporting_is_shown_with_the_busy_cards() {
        let busy = Reattached::Busy {
            why: Busy::StoppedReporting,
            watched: None,
            action: Some(Box::new(status(None, None, Vec::new()).action)),
        };
        assert_eq!(busy.screen(), Screen::Updates);
    }

    #[test]
    fn the_job_is_named_in_the_shared_sentences() {
        let action = status(None, None, Vec::new()).action;
        assert_eq!(
            still_running(&action, "18:43"),
            "An old package file clean-up you started at 18:43 is still running. Here is where it is."
        );
        assert_eq!(
            finished_body(&action, "19:02"),
            "The package cache was cleaned at 19:02, while Tidewise was closed."
        );
    }

    fn running(model: &CleanModel) -> crate::clean_view::Running {
        match model.view() {
            crate::clean_view::View::Running(running) => running,
            other => panic!("not running: {other:?}"),
        }
    }

    fn card_of(model: &CleanModel) -> crate::clean_view::CardView {
        match model.view() {
            crate::clean_view::View::Card(card) => card,
            other => panic!("not a card: {other:?}"),
        }
    }
}
