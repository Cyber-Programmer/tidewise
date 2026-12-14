//! Every job, stop and notice the app can show, walked once: none may come out as an empty word, so a placeholder can
//! never ship (the human, GATE 1 of the journal trim). Each list below is checked against a `match` with no `_` arm, so
//! a new `Action`, `StopReason` or `Notice` does not compile here until it is listed.

use std::collections::BTreeSet;

use tidewise_helper_protocol::{
    Action, ErrorKind, FolderProblem, Freed, JobStatus, Notice, Outcome, STATUS_FORMAT,
    SkippedFolder, StopReason, parse_request,
};

use crate::failure_words::{Screen as WordsScreen, failure_words, notice_line};
use crate::reattach::LockAge;
use crate::reattach::{Answer, Reattached, next};
use crate::reattach_view::{
    finished_body, finished_title, job_name, ran_while_closed, still_running,
};
use crate::remove_model::RemoveModel;
use crate::remove_view::{CardView, over_card};

/// Fails if a list does not hold each number from 0 to `count - 1`.
fn assert_all(kinds: impl Iterator<Item = usize>, count: usize) {
    let seen: BTreeSet<usize> = kinds.collect();
    assert_eq!(
        seen,
        (0..count).collect(),
        "a variant is missing from the list"
    );
}

fn actions() -> Vec<Action> {
    let actions: Vec<Action> = [
        include_str!("../../../tests/fixtures/helper-protocol/install.json"),
        include_str!("../../../tests/fixtures/helper-protocol/update-system.json"),
        include_str!("../../../tests/fixtures/helper-protocol/update-system-and-install.json"),
        include_str!("../../../tests/fixtures/helper-protocol/remove.json"),
        include_str!("../../../tests/fixtures/helper-protocol/clean-package-cache.json"),
        include_str!("../../../tests/fixtures/helper-protocol/trim-journal.json"),
    ]
    .iter()
    .map(|text| parse_request(text.as_bytes()).unwrap().action)
    .collect();
    assert_all(
        actions.iter().map(|action| match action {
            Action::Install(_) => 0,
            Action::UpdateSystem(_) => 1,
            Action::UpdateSystemAndInstall(_) => 2,
            Action::Remove(_) => 3,
            Action::CleanPackageCache(_) => 4,
            Action::TrimJournal(_) => 5,
        }),
        6,
    );
    actions
}

fn stops() -> Vec<StopReason> {
    use StopReason::*;
    let stops = vec![
        InstalledListUnreadable,
        VersionUnreadable,
        VersionsNotCompared,
        UpdatesListUnreadable,
        OutputTooLong,
        DryRunUnreadable,
        DetailsUnreadable,
        TimedOut,
        SilentExit(1),
        KilledBySignal,
        PrivateLockLeft,
        ListsFolderUnusable,
        RepositoryStoppedSigning,
        ListUntrusted,
        ListsNotCopied,
        CheckFolderUnexpected,
        WorkFolderUnusable,
        JobFolderUnusable,
        CommandNotBuilt,
        PacmanNotStarted,
        OutputNotRead,
        ProtectedSetUnreadable,
        LockAppeared,
        CacheFolderLinked,
        CacheFolderUnusable,
        CacheFolderHoldsRepository,
        CleanRulesUnreadable,
        InstalledListChanged,
        TooManyCacheFolders,
        JournalFolderLinked,
        JournalFolderUnusable,
        JournalUnreadable,
        JournalNameInTwoFolders,
    ];
    assert_all(
        stops.iter().map(|stop| match stop {
            InstalledListUnreadable => 0,
            VersionUnreadable => 1,
            VersionsNotCompared => 2,
            UpdatesListUnreadable => 3,
            OutputTooLong => 4,
            DryRunUnreadable => 5,
            DetailsUnreadable => 6,
            TimedOut => 7,
            SilentExit(_) => 8,
            KilledBySignal => 9,
            PrivateLockLeft => 10,
            ListsFolderUnusable => 11,
            RepositoryStoppedSigning => 12,
            ListUntrusted => 13,
            ListsNotCopied => 14,
            CheckFolderUnexpected => 15,
            WorkFolderUnusable => 16,
            JobFolderUnusable => 17,
            CommandNotBuilt => 18,
            PacmanNotStarted => 19,
            OutputNotRead => 20,
            ProtectedSetUnreadable => 21,
            LockAppeared => 22,
            CacheFolderLinked => 23,
            CacheFolderUnusable => 24,
            CacheFolderHoldsRepository => 25,
            CleanRulesUnreadable => 26,
            InstalledListChanged => 27,
            TooManyCacheFolders => 28,
            JournalFolderLinked => 29,
            JournalFolderUnusable => 30,
            JournalUnreadable => 31,
            JournalNameInTwoFolders => 32,
        }),
        33,
    );
    stops
}

fn notices() -> Vec<Notice> {
    let notices: Vec<Notice> = [1, 2]
        .iter()
        .flat_map(|&n| {
            [
                Notice::AuditEntryNotWritten,
                Notice::PackagesNotInstalled(n),
                Notice::PackagesRemoved(n),
                Notice::RemovalIncomplete(n),
                Notice::RemovedNotListed(n),
                Notice::RemovalCheckSkipped,
                Notice::FilesAlreadyGone(n),
                Notice::FilesLeft(n),
                Notice::FilesStillThere(n),
            ]
        })
        .collect();
    assert_all(
        notices.iter().map(|notice| match notice {
            Notice::AuditEntryNotWritten => 0,
            Notice::PackagesNotInstalled(_) => 1,
            Notice::PackagesRemoved(_) => 2,
            Notice::RemovalIncomplete(_) => 3,
            Notice::RemovedNotListed(_) => 4,
            Notice::RemovalCheckSkipped => 5,
            Notice::FilesAlreadyGone(_) => 6,
            Notice::FilesLeft(_) => 7,
            Notice::FilesStillThere(_) => 8,
        }),
        9,
    );
    notices
}

fn word(at: &str, text: &str) {
    assert!(!text.trim().is_empty(), "{at}: an empty word");
}

fn card_words(at: &str, card: &CardView) {
    word(at, &card.title);
    for text in card.body.iter().chain(&card.notes).chain(&card.technical) {
        word(at, text);
    }
    if let Some((_, label)) = &card.primary {
        word(at, label);
    }
}

fn status(action: Action, outcome: Option<Outcome>, notices: Vec<Notice>) -> JobStatus {
    JobStatus {
        format: STATUS_FORMAT,
        helper_pid: 70,
        caller_uid: Some(1000),
        started_at: 1_796_046_180,
        finished_at: outcome.is_some().then_some(1_796_046_240),
        action,
        progress: None,
        step: None,
        activity: None,
        notices,
        lines: Vec::new(),
        outcome,
        freed: Some(Freed {
            files: 1,
            bytes: 4096,
            linked_files: 1,
        }),
        removed_files: Vec::new(),
        skipped_folders: vec![SkippedFolder {
            path: "/srv/cache".to_string(),
            reason: FolderProblem::Linked,
        }],
    }
}

/// The card of a removal, a clean or a trim that is over. Installs and updates have their own screens, whose words are
/// the shared ones checked below.
fn on_apps(action: &Action) -> bool {
    matches!(
        action,
        Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_)
    )
}

fn found(status: JobStatus) -> Reattached {
    let boxed = Box::new(status);
    let answer = match boxed.outcome {
        Some(_) => Answer::Ended(boxed),
        None => Answer::Unknown(boxed),
    };
    next(None, answer, "0").now.unwrap()
}

#[test]
fn every_job_has_a_name_and_every_sentence_about_it() {
    for action in actions() {
        let at = format!("{action:?}");
        word(&at, &job_name(&action));
        word(&at, &still_running(&action, "18:43"));
        word(&at, &finished_title(&action, "18:43"));
        word(&at, &finished_body(&action, "19:02"));
        word(&at, &ran_while_closed(&action, "18:43", Some("19:02")));
        word(&at, &ran_while_closed(&action, "18:43", None));
        if !on_apps(&action) {
            continue;
        }
        let watching = next(
            None,
            Answer::Watch(Box::new(status(action, None, Vec::new()))),
            "0",
        )
        .now
        .unwrap();
        let mut model = RemoveModel::default();
        assert!(model.show_reattached(watching), "{at}");
        let running = model.view().running.expect("a running card");
        word(&at, &running.title);
        word(&at, &running.body);
    }
}

#[test]
fn every_stop_and_every_notice_has_words_on_every_card() {
    let outcomes: Vec<Option<Outcome>> = stops()
        .into_iter()
        .map(|stop| Some(Outcome::Error(ErrorKind::HelperStopped(stop))))
        .chain([
            Some(Outcome::Ok),
            Some(Outcome::Error(ErrorKind::TransactionChanged)),
            None,
        ])
        .collect();
    for action in actions().into_iter().filter(on_apps) {
        for outcome in &outcomes {
            for notice in notices() {
                let at = format!("{action:?} {outcome:?} {notice:?}");
                let found = found(status(action.clone(), outcome.clone(), vec![notice]));
                let Reattached::Over(over) = found else {
                    panic!("{at}: not over");
                };
                let card = over_card(&over);
                card_words(&at, &card);
                if !matches!(outcome, Some(Outcome::Ok)) {
                    assert!(!card.body.is_empty(), "{at}: says nothing");
                }
            }
        }
    }
    for stop in stops() {
        word(&format!("{stop:?}"), stop.code());
        word(&format!("{stop:?}"), &stop.technical_text());
        for screen in [WordsScreen::Install, WordsScreen::Update] {
            let kind = ErrorKind::HelperStopped(stop);
            let words = failure_words(&kind, &[], 2, screen, LockAge::Absent, None);
            word(&format!("{stop:?}"), &words.body);
        }
    }
    for notice in notices() {
        word(&format!("{notice:?}"), &notice.plain_text());
        word(&format!("{notice:?}"), &notice_line(&notice, 2));
    }
}
