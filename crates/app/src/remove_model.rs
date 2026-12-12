//! What the removal is doing (WBS 7.4): checking, asking, running, done. It starts nothing itself: it hands out a
//! `CheckTicket` for the dry run and a `JobTicket` for the helper, and is told what came back. No Slint, no threads.

use std::collections::HashMap;

use tidewise_pacman::{ProtectedInstall, RemovalCheck, RemovalError};

use crate::helper_run::JobEnd;
use crate::job::JobTicket;
use crate::job_view::JobCard;
use crate::reattach::LockAge;
use crate::remove_view::{CardView, Origin};
use tidewise_helper_protocol::Event;

/// One dry run to start: the number says which answer belongs to what is on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckTicket {
    pub number: u64,
    pub targets: Vec<String>,
}

/// What the dry run's thread found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub check: RemovalCheck,
    /// For a `Protected` answer: what the found packages are, and which runs the sign-in screen.
    pub protection: Vec<ProtectedInstall>,
}

/// What the screen shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoveView {
    /// The removal is on screen, in place of the Apps list.
    pub open: bool,
    /// "Checking what would be removed", while the dry run runs.
    pub checking: String,
    pub card: Option<CardView>,
    /// Said above the buttons of a review: a closed password window, or a list that changed.
    pub note: String,
    pub running: Option<JobCard>,
}

/// What the end of a run asks for.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Ended {
    /// What is installed may have changed: lists read before are old.
    pub changed: bool,
    /// Run the dry run again and show what it says.
    pub recheck: Option<CheckTicket>,
}

#[derive(Debug, Default)]
pub struct RemoveModel {}

impl RemoveModel {
    /// Starts on `targets`. `sizes`: installed bytes by name. `None` while a removal is running.
    pub fn open(
        &mut self,
        _origin: Origin,
        _targets: Vec<String>,
        _sizes: HashMap<String, u64>,
    ) -> Option<CheckTicket> {
        None
    }

    /// The answer of the dry run of ticket `number`.
    pub fn checked(&mut self, _number: u64, _result: Result<Checked, RemovalError>) {}

    /// "Uninstall": the helper job to start, from the review only.
    pub fn confirm(&mut self) -> Option<JobTicket> {
        None
    }

    pub fn job_event(&mut self, _number: u64, _event: Event) {}

    pub fn job_ended(&mut self, _number: u64, _end: JobEnd) -> Ended {
        Ended::default()
    }

    /// "Back", "Back to Apps" and Escape. Nothing while a removal runs.
    pub fn back(&mut self) {}

    pub fn job_running(&self) -> bool {
        false
    }

    pub fn set_lock_age(&mut self, _age: LockAge) {}

    pub fn toggle_details(&mut self) {}

    /// The job's clock: `elapsed` seconds since it started.
    pub fn tick(&mut self, _elapsed: u64) {}

    pub fn view(&self) -> RemoveView {
        RemoveView::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remove_view::Primary;
    use tidewise_helper_protocol::{
        Details, ErrorKind, Notice, Outcome, OutputLine, Phase, Progress, ProtectedKind,
        ProtectedPackage, RemovalRefusal, StopReason, parse_request,
    };
    use tidewise_pacman::{PacmanError, RemovalItem, RemovalPlan};

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    fn listed(names: &[&str]) -> Checked {
        Checked {
            check: RemovalCheck::Listed(RemovalPlan {
                items: names
                    .iter()
                    .enumerate()
                    .map(|(index, name)| RemovalItem {
                        name: name.to_string(),
                        version: "1.0-1".to_string(),
                        picked: index == 0,
                        optional_for: Vec::new(),
                    })
                    .collect(),
            }),
            protection: Vec::new(),
        }
    }

    fn opened() -> (RemoveModel, CheckTicket) {
        let mut model = RemoveModel::default();
        let ticket = model
            .open(Origin::Package, strings(&["vlc"]), HashMap::new())
            .expect("a dry run to start");
        (model, ticket)
    }

    fn reviewed() -> RemoveModel {
        let (mut model, ticket) = opened();
        model.checked(ticket.number, Ok(listed(&["vlc", "libx"])));
        model
    }

    fn running() -> (RemoveModel, u64) {
        let mut model = reviewed();
        let job = model.confirm().expect("a job");
        (model, job.number)
    }

    fn title(model: &RemoveModel) -> String {
        model.view().card.map(|card| card.title).unwrap_or_default()
    }

    fn refused(refusal: RemovalRefusal) -> JobEnd {
        JobEnd::Finished(Outcome::Error(ErrorKind::RemovalRefused(refusal)))
    }

    #[test]
    fn opening_asks_for_a_dry_run_and_says_so() {
        let (model, ticket) = opened();
        assert_eq!(ticket.targets, ["vlc"]);
        let view = model.view();
        assert!(view.open);
        assert_eq!(view.checking, "Checking what would be removed");
        assert!(view.card.is_none());
    }

    #[test]
    fn only_the_answer_that_is_wanted_is_shown() {
        let (mut model, first) = opened();
        model.back();
        assert!(!model.view().open);
        let second = model
            .open(Origin::Package, strings(&["mpv"]), HashMap::new())
            .unwrap();
        assert_ne!(first.number, second.number);
        model.checked(first.number, Ok(listed(&["vlc"])));
        assert!(model.view().card.is_none());
        model.checked(second.number, Ok(listed(&["mpv"])));
        assert_eq!(title(&model), "Uninstall mpv?");
    }

    #[test]
    fn a_refusal_of_the_dry_run_is_its_card_and_nothing_can_be_confirmed() {
        let (mut model, ticket) = opened();
        model.checked(
            ticket.number,
            Ok(Checked {
                check: RemovalCheck::NotInstalled(strings(&["vlc"])),
                protection: Vec::new(),
            }),
        );
        assert_eq!(title(&model), "vlc isn't installed any more");
        assert_eq!(model.confirm(), None);
    }

    #[test]
    fn a_dry_run_that_failed_says_nothing_was_removed() {
        let (mut model, ticket) = opened();
        model.checked(
            ticket.number,
            Err(RemovalError::UnknownOwner {
                path: "/x".into(),
                words: "two".to_string(),
            }),
        );
        let card = model.view().card.unwrap();
        assert_eq!(
            card.body,
            [
                "Tidewise couldn't work out which packages are protected, so it didn't remove anything. Nothing was \
              changed."
            ]
        );
        assert_eq!((card.secondary.as_str(), card.primary), ("Back", None));

        let (mut model, ticket) = opened();
        model.checked(
            ticket.number,
            Err(RemovalError::Pacman(PacmanError::Check { reason: "x" })),
        );
        let card = model.view().card.unwrap();
        assert!(card.body[0].ends_with("Nothing was changed."), "{card:?}");
    }

    #[test]
    fn confirming_sends_the_reviewed_list_to_the_helper() {
        let mut model = reviewed();
        let job = model.confirm().expect("a job");
        assert_eq!(job.request.summary, "remove vlc (2 packages)");
        let request = parse_request(&job.request.json).unwrap();
        assert!(format!("{request:?}").contains("libx"));
        assert!(model.job_running());
        assert_eq!(model.confirm(), None, "one job at a time");
        model.back();
        assert!(model.job_running(), "a running removal cannot be left");
    }

    #[test]
    fn the_running_card_counts_what_pacman_removes() {
        let (mut model, number) = running();
        let card = model.view().running.unwrap();
        assert_eq!(card.title, "Waiting for your password");

        model.job_event(
            number,
            Event::Progress(Progress {
                phase: Phase::Installing,
                current: 2,
                total: 6,
            }),
        );
        model.job_event(
            number,
            Event::Output(OutputLine::from_raw("removing libx...")),
        );
        let card = model.view().running.unwrap();
        assert_eq!(card.title, "Removing packages");
        assert_eq!(card.panel.now_line, "Removing libx");
        assert_eq!(card.percent_text, "2 of 6");
        assert!(!card.indeterminate);
        assert_eq!(
            card.hint,
            "You can close this window; the removal carries on."
        );
        assert!(!card.panel.status.contains("/s"), "no speed");
    }

    #[test]
    fn a_removal_that_worked_says_so_and_lists_are_old() {
        let (mut model, number) = running();
        model.job_event(number, Event::Notice(Notice::RemovedNotListed(1)));
        let ended = model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        assert!(ended.changed && ended.recheck.is_none());
        assert_eq!(title(&model), "vlc is uninstalled, and more went with it");
        model.back();
        assert!(!model.view().open);
    }

    #[test]
    fn a_closed_password_window_goes_back_to_the_review() {
        let (mut model, number) = running();
        let ended = model.job_ended(number, JobEnd::PromptClosed);
        assert_eq!(ended, Ended::default());
        assert_eq!(title(&model), "Uninstall vlc?");
        assert_eq!(
            model.view().note,
            "The password prompt was closed. Nothing was changed."
        );
        assert!(model.confirm().is_some());
    }

    #[test]
    fn a_refusal_after_the_password_runs_the_dry_run_again_and_shows_it() {
        for refusal in [
            refused(RemovalRefusal::NotInstalled),
            refused(RemovalRefusal::Needed),
            refused(RemovalRefusal::GroupName),
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
        ] {
            let (mut model, number) = running();
            let recheck = model
                .job_ended(number, refusal.clone())
                .recheck
                .expect("a new dry run");
            assert_eq!(recheck.targets, ["vlc"], "{refusal:?}");
            assert!(!model.view().checking.is_empty());
            // It now gives a list after all: review it again, told why.
            model.checked(recheck.number, Ok(listed(&["vlc"])));
            assert_eq!(title(&model), "Uninstall vlc?");
            assert_eq!(
                model.view().note,
                "The list changed since you looked. Nothing was changed. Check the new list."
            );
        }
    }

    #[test]
    fn a_protected_refusal_the_apps_check_cannot_repeat_uses_the_helpers_words_and_no_remove_command()
     {
        for (package, title_start) in [
            ("vlc", "vlc is a desktop"),
            (
                "sddm",
                "Uninstalling vlc would also remove part of your desktop",
            ),
        ] {
            let (mut model, number) = running();
            let recheck = model
                .job_ended(
                    number,
                    refused(RemovalRefusal::Protected(ProtectedPackage {
                        package: Details::from_raw(package),
                        family: ProtectedKind::Desktop,
                    })),
                )
                .recheck
                .unwrap();
            model.checked(recheck.number, Ok(listed(&["vlc"])));
            let card = model.view().card.unwrap();
            assert!(card.title.starts_with(title_start), "{}", card.title);
            assert!(
                card.commands
                    .iter()
                    .all(|c| !c.starts_with("sudo pacman -Rs")),
                "{:?}",
                card.commands
            );
        }
    }

    #[test]
    fn unreadable_protection_after_the_password_has_its_own_words() {
        let (mut model, number) = running();
        let ended = model.job_ended(
            number,
            JobEnd::Finished(Outcome::Error(ErrorKind::HelperStopped(
                StopReason::ProtectedSetUnreadable,
            ))),
        );
        assert!(ended.recheck.is_none());
        let card = model.view().card.unwrap();
        assert!(
            card.body[0].starts_with("Tidewise couldn't work out which packages are protected")
        );
    }

    #[test]
    fn a_failed_run_has_the_shared_words_and_the_way_back() {
        let (mut model, number) = running();
        let ended = model.job_ended(number, JobEnd::HelperMissing);
        assert!(!ended.changed);
        let card = model.view().card.unwrap();
        assert_eq!(card.title, "Tidewise couldn't uninstall that");
        assert!(card.body[0].contains("Nothing was changed."));
        assert_eq!(
            card.primary,
            Some((Primary::BackToApps, "Back to Apps".to_string()))
        );

        let (mut model, number) = running();
        let ended = model.job_ended(
            number,
            JobEnd::NoResult {
                exit: None,
                unreadable: 0,
                stderr: String::new(),
            },
        );
        assert!(ended.changed, "pacman may have run");
        let card = model.view().card.unwrap();
        assert!(
            card.body[0].contains("whether the removal finished"),
            "{card:?}"
        );
        assert!(!card.commands.is_empty());
    }

    #[test]
    fn news_of_another_job_is_ignored() {
        let (mut model, number) = running();
        model.job_event(number + 1, Event::Notice(Notice::RemovalCheckSkipped));
        assert_eq!(
            model.job_ended(number + 1, JobEnd::PromptClosed),
            Ended::default()
        );
        assert!(model.job_running());
    }
}
