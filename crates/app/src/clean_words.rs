//! The cards for a clean of the package cache that this app did not see start (WBS 8.1, decision 0022). The Cleaner
//! has no screen yet, so they are shown on Apps. No Slint types.

use crate::job_view::JobCard;
use crate::reattach::{Over, Watching};
use crate::remove_view::CardView;

/// The card of a clean that is running.
pub fn running_card(_watching: &Watching) -> JobCard {
    JobCard::default()
}

/// The card of a clean that is over.
pub fn over_card(_over: &Over) -> CardView {
    CardView::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reattach::{Answer, Busy, Press, Reattached, Screen, next};
    use crate::reattach_view::{finished_body, local_time, still_running};
    use crate::remove_model::RemoveModel;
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
                primary: Some((Primary::BackToApps, "Back to Apps".to_string())),
                ..CardView::default()
            }
        );
    }

    #[test]
    fn what_was_freed_is_said_for_none_one_and_linked_files() {
        let after = |freed| ok(freed).body[1..].to_vec();
        assert_eq!(after(freed(0, 0, 0)), ["No package files were removed."]);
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

    #[test]
    fn a_clean_says_its_notices() {
        let notices = vec![
            Notice::CacheFilesAlreadyGone(2),
            Notice::CacheFilesLeft(1),
            Notice::CacheFilesStillThere(1),
        ];
        let card = card(status(Some(Outcome::Ok), freed(1, 4096, 0), notices));
        assert_eq!(
            card.notes,
            [
                "2 files had already been removed.",
                "1 file was left alone because it could not be removed safely.",
                "1 file is still there after Tidewise removed it.",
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
    fn a_refused_clean_says_nothing_was_removed_and_why() {
        let folder = "Tidewise won't clean this package cache folder. Nothing was changed.";
        for (card, words) in [
            (stopped(StopReason::CacheFolderLinked, None), folder),
            (stopped(StopReason::CacheFolderUnusable, None), folder),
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
                Some(Primary::BackToApps)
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
    fn a_running_clean_is_shown_on_apps_in_its_own_words() {
        let watched = next(
            None,
            Answer::Watch(Box::new(status(None, None, Vec::new()))),
            "0",
        )
        .now
        .unwrap();
        assert_eq!(watched.screen(), Screen::Apps);
        let mut model = RemoveModel::default();
        assert!(model.show_reattached(watched.clone()));
        let running = model.view().running.unwrap();
        assert_eq!(running.title, "Cleaning old package files");
        assert_eq!(
            running.body,
            still_running(&status(None, None, Vec::new()).action, &local_time(STARTED))
        );
        assert_eq!(
            running.hint,
            "You can close this window; the clean-up carries on."
        );
        assert!(running.indeterminate && running.stages.is_empty());
    }

    #[test]
    fn a_finished_clean_is_shown_on_apps_and_only_closed() {
        let over = found(status(Some(Outcome::Ok), freed(1, 4096, 0), Vec::new()));
        assert_eq!(over.screen(), Screen::Apps);
        assert_eq!(over.press(), Press::Close);
        let mut model = RemoveModel::default();
        assert!(model.show_reattached(over));
        assert!(model.view().card.unwrap().body[1].starts_with("1 package file was removed"));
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
}
