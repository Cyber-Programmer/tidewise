//! What the removal is doing (WBS 7.4): checking, asking, running, done. It starts nothing itself: it hands out a
//! `CheckTicket` for the dry run and a `JobTicket` for the helper, and is told what came back. No Slint, no threads.

use crate::clean_words;
use std::collections::HashMap;
use tidewise_helper_protocol::Action;

use tidewise_helper_protocol::{ErrorKind, Event, Outcome, RemovalRefusal, StopReason};
use tidewise_pacman::{ProtectedInstall, RemovalCheck, RemovalError, RemovalPlan};

use crate::helper_request::remove_request;
use crate::helper_run::JobEnd;
use crate::job::{Job, JobFailure, JobTicket};
use crate::job_view::{JobCard, removal_card};
use crate::reattach::{LockAge, Reattached};
use crate::reattach_view::{local_time, still_running};
use crate::remove_view::{
    CardView, Origin, check_error_card, done_card, failure_card, helper_protected_card, over_card,
    protected_unreadable_card, refusal_card, review_card,
};
use crate::trim_words;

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
enum Phase {
    #[default]
    Closed,
    /// The dry run of this ticket is wanted.
    Checking(u64),
    Review(RemovalPlan),
    /// A refusal, an error or a result: nothing more happens to it.
    Card(CardView),
    Running {
        plan: RemovalPlan,
        job: Job,
    },
    /// A removal this app did not start: running, or over.
    Reattached(Box<Reattached>),
}

#[derive(Debug, Default)]
pub struct RemoveModel {
    phase: Phase,
    origin: Origin,
    /// What was picked.
    targets: Vec<String>,
    sizes: HashMap<String, u64>,
    last_number: u64,
    /// The helper's refusal, or the changed list, that the dry run running now follows.
    after_refusal: Option<ErrorKind>,
    /// Said above the buttons of the review.
    note: String,
    lock: LockAge,
}

const PROMPT_CLOSED: &str = "The password prompt was closed. Nothing was changed.";
const LIST_CHANGED: &str =
    "The list changed since you looked. Nothing was changed. Check the new list.";

impl RemoveModel {
    /// Starts on `targets`. `sizes`: installed bytes by name. `None` while a removal is running.
    pub fn open(
        &mut self,
        origin: Origin,
        targets: Vec<String>,
        sizes: HashMap<String, u64>,
    ) -> Option<CheckTicket> {
        if self.job_running() {
            return None;
        }
        self.origin = origin;
        self.targets = targets;
        self.sizes = sizes;
        self.after_refusal = None;
        self.note.clear();
        Some(self.check())
    }

    fn check(&mut self) -> CheckTicket {
        self.last_number += 1;
        self.phase = Phase::Checking(self.last_number);
        CheckTicket {
            number: self.last_number,
            targets: self.targets.clone(),
        }
    }

    /// The answer of the dry run of ticket `number`.
    pub fn checked(&mut self, number: u64, result: Result<Checked, RemovalError>) {
        if !matches!(self.phase, Phase::Checking(wanted) if wanted == number) {
            return;
        }
        let refusal = self.after_refusal.take();
        self.phase = match result {
            Err(error) => Phase::Card(check_error_card(&error)),
            Ok(Checked {
                check: RemovalCheck::Listed(plan),
                ..
            }) => match refusal {
                // Root saw what the app cannot: the helper's answer stands.
                Some(ErrorKind::RemovalRefused(RemovalRefusal::Protected(found))) => {
                    Phase::Card(helper_protected_card(&found, &self.targets, self.origin))
                }
                Some(ErrorKind::RemovalRefused(RemovalRefusal::Held)) => Phase::Card(
                    refusal_card(&RemovalCheck::Held, &self.targets, self.origin, &[])
                        .unwrap_or_default(),
                ),
                refusal => {
                    if refusal.is_some() {
                        self.note = LIST_CHANGED.to_string();
                    }
                    Phase::Review(plan)
                }
            },
            Ok(Checked { check, protection }) => Phase::Card(
                refusal_card(&check, &self.targets, self.origin, &protection).unwrap_or_default(),
            ),
        };
    }

    /// "Uninstall": the helper job to start, from the review only.
    pub fn confirm(&mut self) -> Option<JobTicket> {
        let Phase::Review(plan) = &self.phase else {
            return None;
        };
        let plan = plan.clone();
        self.note.clear();
        match remove_request(&plan) {
            Ok(request) => {
                self.last_number += 1;
                let number = self.last_number;
                self.phase = Phase::Running {
                    plan,
                    job: Job::new(number),
                };
                Some(JobTicket { number, request })
            }
            Err(error) => {
                self.phase = Phase::Card(failure_card(
                    &JobFailure::NotSent(error),
                    plan.items.len(),
                    self.lock,
                ));
                None
            }
        }
    }

    pub fn job_event(&mut self, number: u64, event: Event) {
        if let Phase::Running { job, .. } = &mut self.phase
            && job.number == number
        {
            job.event(event);
        }
    }

    pub fn job_ended(&mut self, number: u64, end: JobEnd) -> Ended {
        let Phase::Running { plan, job } = &self.phase else {
            return Ended::default();
        };
        if job.number != number {
            return Ended::default();
        }
        // A result, or none at all, means pacman may have run. The other ends are all from before it.
        let changed = matches!(end, JobEnd::Finished(_) | JobEnd::NoResult { .. });
        let failure = |end| JobFailure::Ended {
            end,
            notices: job.notices.clone(),
            step: job.live.step(),
        };
        let listed = plan.items.len();
        match end {
            JobEnd::PromptClosed => {
                let plan = plan.clone();
                self.note = PROMPT_CLOSED.to_string();
                self.phase = Phase::Review(plan);
            }
            JobEnd::Finished(Outcome::Ok) => {
                self.phase = Phase::Card(done_card(plan, &self.targets, &self.sizes, &job.notices));
            }
            JobEnd::Finished(Outcome::Error(
                kind @ (ErrorKind::RemovalRefused(_) | ErrorKind::TransactionChanged),
            )) => {
                self.after_refusal = Some(kind);
                return Ended {
                    changed,
                    recheck: Some(self.check()),
                };
            }
            JobEnd::Finished(Outcome::Error(ErrorKind::HelperStopped(
                StopReason::ProtectedSetUnreadable,
            ))) => self.phase = Phase::Card(protected_unreadable_card()),
            end => {
                self.phase = Phase::Card(failure_card(&failure(end), listed, self.lock));
            }
        }
        Ended {
            changed,
            recheck: None,
        }
    }

    /// "Back", "Back to Apps" and Escape. Nothing while a removal runs.
    pub fn back(&mut self) {
        if !self.job_running() {
            self.phase = Phase::Closed;
            self.after_refusal = None;
            self.note.clear();
        }
    }

    pub fn job_running(&self) -> bool {
        match &self.phase {
            Phase::Running { .. } => true,
            Phase::Reattached(card) => card.job_running(),
            _ => false,
        }
    }

    /// Shows the card of a removal this app did not start. `false`: the screen is busy with something asked for.
    pub fn show_reattached(&mut self, card: Reattached) -> bool {
        if !matches!(self.phase, Phase::Closed | Phase::Reattached(_)) {
            return false;
        }
        self.phase = Phase::Reattached(Box::new(card));
        true
    }

    pub fn reattached(&self) -> Option<&Reattached> {
        match &self.phase {
            Phase::Reattached(card) => Some(card),
            _ => None,
        }
    }

    /// Takes the card off the screen.
    pub fn clear_reattached(&mut self) {
        if self.reattached().is_some() {
            self.phase = Phase::Closed;
        }
    }

    /// The helper has spoken: the password was given.
    pub fn job_heard(&self) -> bool {
        matches!(&self.phase, Phase::Running { job, .. } if job.live.heard())
    }

    /// The job of the running card, started here or watched.
    fn job_mut(&mut self) -> Option<&mut Job> {
        match &mut self.phase {
            Phase::Running { job, .. } => Some(job),
            Phase::Reattached(card) => match &mut **card {
                Reattached::Watching(watching) => Some(&mut watching.job),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn set_lock_age(&mut self, age: LockAge) {
        self.lock = age;
    }

    pub fn toggle_details(&mut self) {
        if let Some(job) = self.job_mut() {
            job.live.toggle_details();
        }
    }

    /// The job's clock: `elapsed` seconds since it started.
    pub fn tick(&mut self, elapsed: u64) {
        if let Some(job) = self.job_mut() {
            job.live.tick(elapsed);
        }
    }

    pub fn view(&self) -> RemoveView {
        let mut view = RemoveView {
            open: true,
            ..RemoveView::default()
        };
        match &self.phase {
            Phase::Closed => view.open = false,
            Phase::Checking(_) => view.checking = "Checking what would be removed".to_string(),
            Phase::Review(plan) => {
                view.card = Some(review_card(plan, self.origin, &self.sizes));
                view.note.clone_from(&self.note);
            }
            Phase::Card(card) => view.card = Some(card.clone()),
            Phase::Running { job, .. } => view.running = Some(removal_card(job)),
            Phase::Reattached(card) => match &**card {
                Reattached::Watching(watching)
                    if matches!(watching.action, Action::CleanPackageCache(_)) =>
                {
                    view.running = Some(clean_words::running_card(watching));
                }
                Reattached::Watching(watching)
                    if matches!(watching.action, Action::TrimJournal(_)) =>
                {
                    view.running = Some(trim_words::running_card(watching));
                }
                Reattached::Watching(watching) => {
                    let mut running = removal_card(&watching.job);
                    running.body =
                        still_running(&watching.action, &local_time(watching.id.started_at));
                    view.running = Some(running);
                }
                Reattached::Over(over) => view.card = Some(over_card(over)),
                // The busy cards are on Updates.
                Reattached::Busy { .. } => view.open = false,
            },
        }
        view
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

    // --- A removal this app did not start (WBS 6.25b) ---

    use crate::reattach::{Answer, next};
    use tidewise_helper_protocol::{Action, InstalledItem, JobStatus, Remove, parse_status};

    fn status(outcome: Option<Outcome>, notices: Vec<Notice>) -> JobStatus {
        let text = include_str!("../../../tests/fixtures/helper-status/running.json");
        let mut status = parse_status(text.as_bytes()).unwrap();
        status.action = Action::Remove(Remove {
            targets: vec!["firefox".to_string()],
            transaction: ["mailcap", "firefox"]
                .map(|name| InstalledItem {
                    name: name.to_string(),
                    version: "1-1".to_string(),
                })
                .to_vec(),
        });
        status.notices = notices;
        status.finished_at = outcome.is_some().then_some(status.started_at + 60);
        status.outcome = outcome;
        status
    }

    fn found(status: &JobStatus) -> Reattached {
        let boxed = Box::new(status.clone());
        let answer = if status.outcome.is_some() {
            Answer::Ended(boxed)
        } else {
            Answer::Unknown(boxed)
        };
        next(None, answer, "0").now.unwrap()
    }

    fn watching() -> Reattached {
        let answer = Answer::Watch(Box::new(status(None, Vec::new())));
        next(None, answer, "0").now.unwrap()
    }

    fn shown(card: Reattached) -> RemoveModel {
        let mut model = RemoveModel::default();
        assert!(model.show_reattached(card));
        model
    }

    /// No word of the update or install cards, anywhere on it.
    fn assert_neutral(view: &RemoveView) {
        let all = format!("{view:?}");
        for word in ["update", "Update", "up to date", "install of", "Install"] {
            assert!(!all.contains(word), "{word:?} in {all}");
        }
    }

    #[test]
    fn a_watched_removal_is_the_running_card_and_cannot_be_left() {
        let status = status(None, Vec::new());
        let mut model = shown(watching());
        assert!(model.job_running());
        model.back();
        let view = model.view();
        assert!(view.open);
        let card = view.running.clone().unwrap();
        assert_eq!(card.title, "Removing packages");
        assert_eq!(
            card.body,
            still_running(
                &status.action,
                &crate::reattach_view::local_time(status.started_at)
            )
        );
        assert_eq!(
            card.hint,
            "You can close this window; the removal carries on."
        );
        assert_neutral(&view);
        assert_eq!(
            model.open(Origin::Package, strings(&["vlc"]), HashMap::new()),
            None
        );
    }

    #[test]
    fn a_removal_that_ended_while_closed_says_so_and_what_happened() {
        let status = status(Some(Outcome::Ok), vec![Notice::RemovalIncomplete(1)]);
        let model = shown(found(&status));
        assert!(!model.job_running());
        let view = model.view();
        let card = view.card.clone().unwrap();
        assert_eq!(card.title, "firefox is partly uninstalled");
        assert!(
            card.body[0].starts_with("The uninstall you started at "),
            "{card:?}"
        );
        assert!(card.body[1].starts_with("1 package from your list is still installed."));
        assert_eq!(
            card.primary,
            Some((Primary::BackToApps, "Back to Apps".to_string()))
        );
        assert_neutral(&view);
    }

    #[test]
    fn a_watched_removal_that_worked_says_how_many_went() {
        let ended = Answer::Ended(Box::new(status(Some(Outcome::Ok), Vec::new())));
        let card = next(Some(watching()), ended, "0").now.unwrap();
        let mut model = shown(watching());
        assert!(model.show_reattached(card));
        let card = model.view().card.unwrap();
        assert_eq!(card.title, "firefox is uninstalled");
        assert_eq!(card.body, ["2 packages were removed."]);
        model.back();
        assert!(!model.view().open && model.reattached().is_none());
    }

    #[test]
    fn a_failed_or_unknown_removal_claims_only_what_is_known() {
        let kind = ErrorKind::PacmanFailed(Details::from_raw("error: no space left"));
        let model = shown(found(&status(Some(Outcome::Error(kind)), Vec::new())));
        let view = model.view();
        let card = view.card.clone().unwrap();
        assert_eq!(card.title, "The removal ended with an error");
        assert!(card.technical.contains(&"error: no space left".to_string()));
        assert_neutral(&view);

        let model = shown(found(&status(None, Vec::new())));
        let view = model.view();
        let card = view.card.clone().unwrap();
        assert!(
            card.body
                .iter()
                .any(|line| line.contains("whether the removal finished")),
            "{card:?}"
        );
        assert!(!card.commands.is_empty());
        assert_neutral(&view);
    }

    #[test]
    fn a_changed_list_found_later_is_not_told_in_install_words() {
        let ended = status(
            Some(Outcome::Error(ErrorKind::TransactionChanged)),
            Vec::new(),
        );
        let card = shown(found(&ended)).view().card.unwrap();
        assert_eq!(
            card.body[1..],
            ["The list changed since you looked. Nothing was changed."]
        );
        let all = format!("{card:?}");
        assert!(
            !all.contains("installing") && !all.contains("system update"),
            "{all}"
        );
    }

    #[test]
    fn a_review_being_looked_at_keeps_the_screen() {
        let mut model = reviewed();
        assert!(!model.show_reattached(watching()));
        model.clear_reattached();
        assert_eq!(title(&model), "Uninstall vlc?");
    }

    #[test]
    fn an_ended_removal_belongs_on_apps() {
        use crate::reattach::Screen;
        assert_eq!(watching().screen(), Screen::Apps);
        assert_eq!(
            found(&status(Some(Outcome::Ok), Vec::new())).screen(),
            Screen::Apps
        );
    }
}
