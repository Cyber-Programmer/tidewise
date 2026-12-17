//! The cards for a journal trim that this app did not see start (WBS 8.6, decision 0022). The Cleaner has no screen yet,
//! so they are shown on Apps, like a clean of the package cache. No Slint types.

use tidewise_helper_protocol::{ErrorKind, Freed, Notice, Outcome, StopReason};

use crate::failure_words::{
    JOURNAL_FOLDER_REFUSED, JOURNAL_NAME_TWICE, JOURNAL_UNREADABLE, unchecked_removals,
};
use crate::job_view::JobCard;
use crate::reattach::{Over, Watching};
use crate::reattach_view::{
    finished_body, finished_title, job_name, local_time, ran_while_closed, still_running,
};
use crate::remove_view::{CardView, Primary};
use crate::size_text::format_size;

/// What is true of a trim whose end nobody saw. The Cleaner's own unknown-result card says it too (WBS 8.10).
pub const UNKNOWN_TRIM_END: &str =
    "How it ended is not known. Some old journal entries may have been removed.";
/// journald's own vacuum took some of the confirmed files first (decision 0022).
const ALREADY_GONE: &str =
    "The system had already removed some of the old entries on its own. Nothing extra was removed.";

/// The card of a trim that is running. The helper reports no progress for it, so the bar only moves.
pub fn running_card(watching: &Watching) -> JobCard {
    JobCard {
        title: "Removing old journal entries".to_string(),
        body: still_running(&watching.action, &local_time(watching.id.started_at)),
        hint: "You can close this window; the clean-up carries on.".to_string(),
        indeterminate: true,
        ..JobCard::default()
    }
}

/// The card of a trim that is over.
pub fn over_card(over: &Over) -> CardView {
    let started = local_time(over.id.started_at);
    let ended = over.finished_at.map(local_time);
    // An `ok` trim can have removed nothing: then the words follow what actually went.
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
    let done = over.outcome == Some(Outcome::Ok) && !(nothing_went && (left || unchecked));
    let mut card = CardView {
        title: if done {
            finished_title(&over.action, &started)
        } else {
            format!(
                "Tidewise couldn't finish the {} you started at {started}",
                job_name(&over.action)
            )
        },
        notes: over.notices.iter().map(note).collect(),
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
        None => card.body.push(UNKNOWN_TRIM_END.to_string()),
    }
    if let Some(freed) = over.freed {
        // Never "nothing" beside a removed name or a removal that could not be checked.
        if !(went_nowhere(freed) && (unchecked || !over.removed_files.is_empty())) {
            card.body.extend(freed_lines(freed));
        }
    }
    card.technical.extend(over.lines.iter().cloned());
    if !over.removed_files.is_empty() {
        card.technical.push("Removed files:".to_string());
        card.technical.extend(over.removed_files.iter().cloned());
    }
    card
}

/// Why the trim did not finish. `removing` is true when the helper got as far as its removals.
fn why(kind: &ErrorKind, removing: bool) -> &'static str {
    match kind {
        ErrorKind::HelperStopped(
            StopReason::JournalFolderLinked | StopReason::JournalFolderUnusable,
        ) => JOURNAL_FOLDER_REFUSED,
        ErrorKind::HelperStopped(StopReason::JournalUnreadable) => JOURNAL_UNREADABLE,
        ErrorKind::HelperStopped(StopReason::JournalNameInTwoFolders) => JOURNAL_NAME_TWICE,
        ErrorKind::TransactionChanged => {
            "The journal changed since you reviewed it. Nothing was removed."
        }
        _ if removing => "Tidewise couldn't finish removing the old journal entries.",
        _ => "Tidewise couldn't remove the old journal entries. Nothing was removed.",
    }
}

/// A notice in the words of a trim: the shared ones speak of files without saying which.
fn note(notice: &Notice) -> String {
    match notice {
        Notice::FilesAlreadyGone(_) => ALREADY_GONE.to_string(),
        Notice::FilesLeft(1) => {
            "1 journal file was left alone, because it changed or couldn't be removed.".to_string()
        }
        Notice::FilesLeft(count) => format!(
            "{count} journal files were left alone, because they changed or couldn't be removed."
        ),
        Notice::FilesStillThere(count) => unchecked_removals(*count),
        other => other.plain_text(),
    }
}

/// Not one file was removed, not even a linked one.
fn went_nowhere(freed: Freed) -> bool {
    freed.files == 0 && freed.linked_files == 0
}

fn freed_lines(freed: Freed) -> Vec<String> {
    let mut lines = Vec::new();
    let size = format_size(freed.bytes);
    match freed.files {
        0 if went_nowhere(freed) => lines.push("Nothing was removed.".to_string()),
        0 => {}
        1 => lines.push(format!("1 journal file was removed, freeing {size}.")),
        files => lines.push(format!(
            "{files} journal files were removed, freeing {size}."
        )),
    }
    match freed.linked_files {
        0 => {}
        1 => lines.push(
            "1 journal file was removed without freeing space, because another copy of it is still linked."
                .to_string(),
        ),
        files => lines.push(format!(
            "{files} journal files were removed without freeing space, because another copy of each is still linked."
        )),
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean_model::CleanModel;
    use crate::reattach::{Answer, Press, Reattached, Screen, next};
    use tidewise_helper_protocol::{Action, JobStatus, JournalAge, STATUS_FORMAT, TrimJournal};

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
                primary: Some((Primary::BackToCleanUp, "Back to Clean up".to_string())),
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
        let mut left = status(Some(Outcome::Ok), freed(0, 0), vec![Notice::FilesLeft(3)]);
        left.removed_files.clear();
        let card = card(left);
        assert!(
            card.title.starts_with("Tidewise couldn't finish"),
            "{}",
            card.title
        );
        assert_eq!(card.body[1..], ["Nothing was removed."]);
    }

    /// Review 8.6 R-05.
    #[test]
    fn removals_that_could_not_be_checked_are_counted_never_called_nothing() {
        for (count, words) in [
            (
                1,
                "Tidewise couldn't check 1 removal, so that file may or may not be gone.",
            ),
            (
                3,
                "Tidewise couldn't check 3 removals, so those files may or may not be gone.",
            ),
        ] {
            let notices = vec![Notice::FilesStillThere(count)];
            let mut unchecked = status(Some(Outcome::Ok), freed(0, 0), notices);
            unchecked.removed_files.clear();
            let card = card(unchecked);
            assert!(
                card.title.starts_with("Tidewise couldn't finish"),
                "{}",
                card.title
            );
            assert_eq!(card.body.len(), 1, "{:?}", card.body);
            assert_eq!(card.notes, [words]);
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
        assert_eq!(watching.screen(), Screen::Clean);
        let mut model = CleanModel::default();
        assert!(model.show_reattached(watching));
        assert_eq!(running(&model).title, "Removing old journal entries");
        let over = found(status(Some(Outcome::Ok), freed(1, 4096), Vec::new()));
        assert_eq!(over.screen(), Screen::Clean);
        assert_eq!(over.press(), Press::Close);
    }

    fn running(model: &CleanModel) -> crate::clean_view::Running {
        match model.view() {
            crate::clean_view::View::Running(running) => running,
            other => panic!("not running: {other:?}"),
        }
    }
}
