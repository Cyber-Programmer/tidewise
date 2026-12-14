//! The cards for a journal trim that this app did not see start (WBS 8.6, decision 0022). The Cleaner has no screen yet,
//! so they are shown on Apps, like a clean of the package cache. No Slint types.

use crate::job_view::JobCard;
use crate::reattach::{Over, Watching};
use crate::remove_view::CardView;

const ALREADY_GONE: &str = "";

pub fn running_card(_watching: &Watching) -> JobCard {
    JobCard::default()
}

pub fn over_card(_over: &Over) -> CardView {
    CardView::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure_words::{JOURNAL_FOLDER_REFUSED, JOURNAL_NAME_TWICE, JOURNAL_UNREADABLE};
    use crate::reattach::{Answer, Press, Reattached, Screen, next};
    use crate::reattach_view::local_time;
    use crate::remove_model::RemoveModel;
    use crate::remove_view::Primary;
    use tidewise_helper_protocol::{Action, JobStatus, JournalAge, STATUS_FORMAT, TrimJournal};
    use tidewise_helper_protocol::{ErrorKind, Freed, Notice, Outcome, StopReason};

    const STARTED: u64 = 1_796_046_180;
    const ENDED: u64 = STARTED + 60;
    const NAME: &str =
        "system@0123456789abcdef0123456789abcdef-0000000000000001-000660c361ae522b.journal";

    fn status(outcome: Option<Outcome>, freed: Option<Freed>, notices: Vec<Notice>) -> JobStatus {
        JobStatus {
            format: STATUS_FORMAT,
            helper_pid: 70,
            caller_uid: Some(1000),
            started_at: STARTED,
            finished_at: outcome.is_some().then_some(ENDED),
            action: Action::TrimJournal(TrimJournal {
                age: JournalAge::TwoWeeks,
                files: vec![NAME.to_string()],
            }),
            progress: None,
            step: None,
            activity: None,
            notices,
            lines: Vec::new(),
            outcome,
            freed,
            removed_files: vec![NAME.to_string()],
            skipped_folders: Vec::new(),
        }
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
            Reattached::Over(over) => crate::remove_view::over_card(&over),
            other => panic!("not over: {other:?}"),
        }
    }

    fn freed(files: u32, bytes: u64) -> Option<Freed> {
        Some(Freed {
            files,
            bytes,
            linked_files: 0,
        })
    }

    #[test]
    fn a_finished_trim_says_what_was_freed() {
        let (started, ended) = (local_time(STARTED), local_time(ENDED));
        assert_eq!(
            card(status(Some(Outcome::Ok), freed(3, 24_000_000), Vec::new())),
            CardView {
                title: format!("The old journal entry clean-up you started at {started} finished"),
                body: vec![
                    format!(
                        "Old journal entries were removed at {ended}, while Tidewise was closed."
                    ),
                    "3 journal files were removed, freeing 24.0 MB.".to_string(),
                ],
                primary: Some((Primary::BackToApps, "Back to Apps".to_string())),
                technical: vec!["Removed files:".to_string(), NAME.to_string()],
                ..CardView::default()
            }
        );
    }

    #[test]
    fn a_shrunk_list_is_said_in_the_journals_own_words() {
        let card = card(status(
            Some(Outcome::Ok),
            freed(1, 4096),
            vec![Notice::FilesAlreadyGone(2)],
        ));
        assert_eq!(card.notes, [ALREADY_GONE]);
    }

    #[test]
    fn a_refused_trim_says_why_and_that_nothing_went() {
        let started = local_time(STARTED);
        for (kind, sentence) in [
            (
                ErrorKind::TransactionChanged,
                "The journal changed since you reviewed it. Nothing was removed.",
            ),
            (
                ErrorKind::HelperStopped(StopReason::JournalFolderLinked),
                JOURNAL_FOLDER_REFUSED,
            ),
            (
                ErrorKind::HelperStopped(StopReason::JournalFolderUnusable),
                JOURNAL_FOLDER_REFUSED,
            ),
            (
                ErrorKind::HelperStopped(StopReason::JournalUnreadable),
                JOURNAL_UNREADABLE,
            ),
            (
                ErrorKind::HelperStopped(StopReason::JournalNameInTwoFolders),
                JOURNAL_NAME_TWICE,
            ),
        ] {
            let card = card(status(Some(Outcome::Error(kind.clone())), None, Vec::new()));
            assert_eq!(
                card.title,
                format!(
                    "Tidewise couldn't finish the old journal entry clean-up you started at {started}"
                )
            );
            assert_eq!(card.body[1], sentence, "{kind:?}");
        }
    }

    #[test]
    fn a_trim_that_removed_nothing_and_left_files_is_not_called_finished() {
        for notice in [Notice::FilesLeft(3), Notice::FilesStillThere(1)] {
            let card = card(status(Some(Outcome::Ok), freed(0, 0), vec![notice]));
            assert!(
                card.title.starts_with("Tidewise couldn't finish"),
                "{}",
                card.title
            );
            assert_eq!(card.body[1..], ["Nothing was removed."]);
        }
    }

    #[test]
    fn a_trim_is_watched_and_closed_on_apps() {
        let watching = next(
            None,
            Answer::Watch(Box::new(status(None, None, Vec::new()))),
            "0",
        )
        .now
        .unwrap();
        assert_eq!(watching.screen(), Screen::Apps);
        let mut model = RemoveModel::default();
        assert!(model.show_reattached(watching));
        assert_eq!(
            model.view().running.unwrap().title,
            "Removing old journal entries"
        );
        let over = found(status(Some(Outcome::Ok), freed(1, 4096), Vec::new()));
        assert_eq!(over.screen(), Screen::Apps);
        assert_eq!(over.press(), Press::Close);
    }
}
