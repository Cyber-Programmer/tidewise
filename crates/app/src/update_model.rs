//! View model for "Update system" (WBS 6.5): check, review (or up to date, or blocked), the helper run, done or failed.
//! Plain Rust, no Slint, no threads, no clock. It runs nothing: it hands out tickets and is handed the answers.

use crate::error_words::{Doing, ErrorText, error_text};
use crate::helper_request::update_request;
use crate::helper_run::JobEnd;
use crate::job::{Job, JobFailure, JobTicket};
use crate::reattach::{LockAge, Reattached, Screen as ReattachScreen};
use crate::update_check::ListsNote;
use crate::update_words::{CHECK_FAILED, UpdateBlock, needs_restart};
use tidewise_helper_protocol::{ErrorKind, Event, Notice, Outcome};
use tidewise_pacman::{PacmanError, RefreshWhy, UpdateLookup, UpdatePlan};

/// One check to run: refresh the private lists (`why`), then read the review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckTicket {
    pub number: u64,
    pub why: RefreshWhy,
}

/// What a check found.
pub type CheckResult = Result<(UpdateLookup, Option<ListsNote>), PacmanError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Updating {
    pub plan: UpdatePlan,
    pub job: Job,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Closed,
    Checking,
    /// Nothing the update would install. The plan may still list held packages and replacements.
    UpToDate(Box<UpdatePlan>),
    Review(Box<UpdatePlan>),
    Blocked(UpdateBlock),
    Failed {
        text: ErrorText,
    },
    /// The helper is running (or the password window is open). Nothing here can stop it.
    Updating(Box<Updating>),
    Updated {
        notices: Vec<Notice>,
        restart: bool,
    },
    UpdateFailed(JobFailure),
    /// A job this app did not start (WBS 6.25b).
    Reattached(Box<Reattached>),
}

/// What the end of a job means for the screens.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ended {
    /// Lists read before are old.
    pub may_have_changed: bool,
    /// The package lists changed since the review: run this check now.
    pub check: Option<CheckTicket>,
}

#[derive(Debug, Default)]
pub struct UpdateModel {
    phase: Phase,
    last_number: u64,
    /// How many packages the confirmed list of the last run had.
    listed: usize,
    /// The check whose answer is wanted.
    wanted: Option<u64>,
    lists_note: Option<ListsNote>,
    /// The next review follows a list that changed under the user.
    lists_changed: bool,
    /// The helper refused: the next refresh may not trust the age of the private lists.
    refused: bool,
    prompt_closed: bool,
    focus_serial: u32,
    /// What was known about pacman's `db.lck` when the last job ended (WBS 6.22): the words of a `DatabaseLocked`
    /// refusal depend on it.
    lock_age: LockAge,
}

impl UpdateModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Told by the window, before `job_ended`, when a job ended with `DatabaseLocked`.
    pub fn set_lock_age(&mut self, age: LockAge) {
        self.lock_age = age;
    }

    pub fn lock_age(&self) -> LockAge {
        self.lock_age
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Changes whenever a new card appears, so the window moves the focus.
    pub fn focus_serial(&self) -> u32 {
        self.focus_serial
    }

    fn refocus(&mut self) {
        self.focus_serial = self.focus_serial.wrapping_add(1);
    }

    /// Why the review was made with older lists, if it was.
    pub fn lists_note(&self) -> Option<ListsNote> {
        self.lists_note
    }

    /// The review says the lists changed since the user looked.
    pub fn lists_changed(&self) -> bool {
        self.lists_changed
    }

    pub fn prompt_was_closed(&self) -> bool {
        self.prompt_closed
    }

    /// "Check for updates" and "Check again". `None` while a check or an update is already running.
    pub fn check(&mut self) -> Option<CheckTicket> {
        if matches!(self.phase, Phase::Checking) || self.job_running() {
            return None;
        }
        let why = if self.refused {
            RefreshWhy::AfterRefusal
        } else {
            RefreshWhy::Opening
        };
        self.lists_changed = false;
        Some(self.start_check(why))
    }

    fn start_check(&mut self, why: RefreshWhy) -> CheckTicket {
        self.refused = false;
        self.prompt_closed = false;
        self.lists_note = None;
        self.last_number += 1;
        self.wanted = Some(self.last_number);
        self.phase = Phase::Checking;
        self.refocus();
        CheckTicket {
            number: self.last_number,
            why,
        }
    }

    /// The answer of check `number`; one that is no longer wanted is dropped.
    pub fn checked(&mut self, number: u64, result: CheckResult) {
        if self.wanted != Some(number) {
            return;
        }
        self.wanted = None;
        self.phase = match result {
            Ok((UpdateLookup::HeldBlock(block), note)) => {
                self.lists_note = note;
                Phase::Blocked(UpdateBlock::Held(block))
            }
            Ok((UpdateLookup::Asks(questions), note)) => {
                self.lists_note = note;
                Phase::Blocked(UpdateBlock::Pick(questions))
            }
            Ok((UpdateLookup::Blocked(blocker), note)) => {
                self.lists_note = note;
                Phase::Blocked(UpdateBlock::Check(blocker))
            }
            Ok((UpdateLookup::Plan(plan), note)) => {
                self.lists_note = note;
                reviewed(plan)
            }
            Err(error) => {
                let mut text = error_text(&error, Doing::CheckingUpdates);
                text.title = CHECK_FAILED.to_string();
                Phase::Failed { text }
            }
        };
        self.refocus();
    }

    /// Leaves the screen. A running job stays: there is no stop.
    pub fn cancel(&mut self) {
        if self.job_running() {
            return;
        }
        self.wanted = None;
        self.lists_changed = false;
        self.refused = false;
        self.phase = Phase::Closed;
        self.refocus();
    }

    pub fn reattached(&self) -> Option<&Reattached> {
        match &self.phase {
            Phase::Reattached(card) => Some(card),
            _ => None,
        }
    }

    /// Takes the card off the screen, to hand it on.
    pub fn take_reattached(&mut self) -> Option<Reattached> {
        if !matches!(self.phase, Phase::Reattached(_)) {
            return None;
        }
        match std::mem::take(&mut self.phase) {
            Phase::Reattached(card) => Some(*card),
            _ => None,
        }
    }

    /// Shows `card`. `false`: the screen is doing something the user asked for, and keeps it.
    pub fn show_reattached(&mut self, card: Reattached) -> bool {
        if card.screen() == ReattachScreen::Apps {
            return false;
        }
        let new_card = match &self.phase {
            Phase::Closed => true,
            Phase::Reattached(old) => {
                std::mem::discriminant(&**old) != std::mem::discriminant(&card)
            }
            _ => return false,
        };
        self.phase = Phase::Reattached(Box::new(card));
        if new_card {
            self.refocus();
        }
        true
    }

    /// The review's Update button: `Some` means "start the helper now".
    pub fn start_update(&mut self) -> Option<JobTicket> {
        let Phase::Review(plan) = &self.phase else {
            return None;
        };
        let plan = (**plan).clone();
        self.prompt_closed = false;
        self.lists_changed = false;
        self.refocus();
        match update_request(&plan) {
            Ok(request) => {
                self.last_number += 1;
                self.listed = plan.items.len();
                self.phase = Phase::Updating(Box::new(Updating {
                    plan,
                    job: Job::new(self.last_number),
                }));
                Some(JobTicket {
                    number: self.last_number,
                    request,
                })
            }
            Err(error) => {
                self.phase = Phase::UpdateFailed(JobFailure::NotSent(error));
                None
            }
        }
    }

    /// Whether the helper is running (or its password window is open): closing the window then needs a word first.
    pub fn job_running(&self) -> bool {
        match &self.phase {
            Phase::Updating(_) => true,
            Phase::Reattached(card) => card.job_running(),
            _ => false,
        }
    }

    /// How many packages the confirmed list of the last run had.
    pub fn listed(&self) -> usize {
        self.listed
    }

    /// Once a second while the job runs; `now` in seconds since the helper's first word.
    pub fn job_tick(&mut self, now: u64) {
        match &mut self.phase {
            Phase::Updating(running) => running.job.live.tick(now),
            Phase::Reattached(card) => card.tick(now),
            _ => {}
        }
    }

    /// "Show details" / "Hide details" on the running card.
    pub fn toggle_details(&mut self) {
        match &mut self.phase {
            Phase::Updating(running) => running.job.live.toggle_details(),
            Phase::Reattached(card) => card.toggle_details(),
            _ => {}
        }
    }

    /// The helper has said something, so the password was given.
    pub fn job_heard(&self) -> bool {
        matches!(&self.phase, Phase::Updating(running) if running.job.live.heard())
    }

    pub fn job_event(&mut self, number: u64, event: Event) {
        if let Phase::Updating(running) = &mut self.phase
            && running.job.number == number
        {
            running.job.event(event);
        }
    }

    /// Job `number` is over.
    pub fn job_ended(&mut self, number: u64, end: JobEnd) -> Ended {
        let Phase::Updating(running) = &self.phase else {
            return Ended::default();
        };
        if running.job.number != number {
            return Ended::default();
        }
        // A result, or none at all, means pacman may have run. The other ends are all from before it.
        let may_have_changed = matches!(end, JobEnd::Finished(_) | JobEnd::NoResult { .. });
        let mut check = None;
        match end {
            JobEnd::Finished(Outcome::Ok) => {
                let installed = running.plan.items.iter().map(|i| i.package.name.as_str());
                self.phase = Phase::Updated {
                    restart: needs_restart(installed),
                    notices: running.job.notices.clone(),
                };
            }
            JobEnd::PromptClosed => {
                self.prompt_closed = true;
                self.phase = Phase::Review(Box::new(running.plan.clone()));
            }
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)) => {
                self.lists_changed = true;
                check = Some(self.start_check(RefreshWhy::AfterRefusal));
            }
            end => {
                self.refused = matches!(end, JobEnd::Finished(Outcome::Error(_)));
                self.phase = Phase::UpdateFailed(JobFailure::Ended {
                    notices: running.job.notices.clone(),
                    end,
                    step: running.job.live.step(),
                });
            }
        }
        self.refocus();
        Ended {
            may_have_changed,
            check,
        }
    }
}

/// Where a plan leads: nothing to do, a reason it cannot go on, or the review.
fn reviewed(plan: Box<UpdatePlan>) -> Phase {
    // A replacement comes first: pacman would not do what the list says (WBS 7.5 does replacements).
    if !plan.replacements.is_empty() {
        Phase::Blocked(UpdateBlock::Replacement(plan.replacements))
    } else if plan.items.is_empty() {
        Phase::UpToDate(plan)
    } else if !plan.conflicts.is_empty() {
        Phase::Blocked(UpdateBlock::Conflict(plan.conflicts))
    } else {
        Phase::Review(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reattach::{Answer, next};
    use tidewise_helper_protocol::{Phase as Stage, Progress, Step, StopReason};
    use tidewise_pacman::{
        Conflict, HeldBlock, NotFresh, PackageRef, PlanItem, ProviderQuestion, Role,
    };

    fn pkg(name: &str) -> PackageRef {
        PackageRef {
            repo: "extra".to_string(),
            name: name.to_string(),
        }
    }

    fn item(name: &str) -> PlanItem {
        PlanItem {
            package: pkg(name),
            version: "2-1".to_string(),
            role: Role::Update,
            installed_version: Some("1-1".to_string()),
            download_size: 1,
            installed_size: 2,
            installed_size_text: String::new(),
            current_size: Some(1),
        }
    }

    fn plan(names: &[&str]) -> UpdatePlan {
        UpdatePlan {
            items: names.iter().map(|name| item(name)).collect(),
            ..UpdatePlan::default()
        }
    }

    fn found(plan: UpdatePlan) -> CheckResult {
        Ok((UpdateLookup::Plan(Box::new(plan)), None))
    }

    /// A model showing the review of `plan`.
    fn reviewing(plan: UpdatePlan) -> UpdateModel {
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        model.checked(ticket.number, found(plan));
        model
    }

    /// A model whose update job is running.
    fn updating(names: &[&str]) -> (UpdateModel, u64) {
        let mut model = reviewing(plan(names));
        let job = model.start_update().unwrap();
        (model, job.number)
    }

    #[test]
    fn a_check_refreshes_as_an_opening_and_a_second_one_waits() {
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        assert_eq!(ticket.why, RefreshWhy::Opening);
        assert_eq!(*model.phase(), Phase::Checking);
        assert_eq!(model.check(), None);
    }

    #[test]
    fn an_answer_to_a_cancelled_check_is_dropped() {
        let mut model = UpdateModel::new();
        let old = model.check().unwrap();
        model.cancel();
        assert_eq!(*model.phase(), Phase::Closed);
        let new = model.check().unwrap();
        model.checked(old.number, found(plan(&["zsh"])));
        assert_eq!(*model.phase(), Phase::Checking);
        model.checked(new.number, found(plan(&["zsh"])));
        assert!(matches!(model.phase(), Phase::Review(_)));
    }

    #[test]
    fn nothing_listed_is_up_to_date() {
        let mut model = reviewing(plan(&[]));
        assert!(matches!(model.phase(), Phase::UpToDate(_)));
        assert_eq!(model.start_update(), None);
    }

    #[test]
    fn a_held_package_a_conflict_or_a_pick_blocks_the_update() {
        let held = HeldBlock {
            package: "a".to_string(),
            held: "b".to_string(),
        };
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        model.checked(
            ticket.number,
            Ok((UpdateLookup::HeldBlock(held.clone()), None)),
        );
        assert_eq!(*model.phase(), Phase::Blocked(UpdateBlock::Held(held)));

        let conflict = Conflict {
            package: "a".to_string(),
            installed: "b".to_string(),
        };
        let mut with_conflict = plan(&["a"]);
        with_conflict.conflicts.push(conflict.clone());
        let mut model = reviewing(with_conflict);
        assert_eq!(
            *model.phase(),
            Phase::Blocked(UpdateBlock::Conflict(vec![conflict]))
        );
        assert_eq!(model.start_update(), None);
    }

    #[test]
    fn pacmans_questions_and_a_stopped_check_block_before_the_password() {
        let question = ProviderQuestion {
            dependency: "v".to_string(),
            candidates: vec![pkg("p")],
        };
        let blocker = tidewise_pacman::Blocker::DatabaseMoved {
            path: "/srv/db".to_string(),
        };
        for (lookup, block) in [
            (
                UpdateLookup::Asks(vec![question.clone()]),
                UpdateBlock::Pick(vec![question]),
            ),
            (
                UpdateLookup::Blocked(blocker.clone()),
                UpdateBlock::Check(blocker),
            ),
        ] {
            let mut model = UpdateModel::new();
            let ticket = model.check().expect("a check");
            model.checked(ticket.number, Ok((lookup, None)));
            assert_eq!(*model.phase(), Phase::Blocked(block));
            assert_eq!(model.start_update(), None);
        }
    }

    /// Decision of 27 Nov: any replacement blocks, whatever else is listed.
    #[test]
    fn a_replacement_blocks_the_update_before_the_password() {
        let replacement = tidewise_pacman::Replacement {
            new: pkg("new"),
            old: "old".to_string(),
        };
        for names in [&["new"][..], &["zsh", "new"][..]] {
            let mut blocked = plan(names);
            blocked.replacements.push(replacement.clone());
            let mut model = reviewing(blocked);
            assert_eq!(
                *model.phase(),
                Phase::Blocked(UpdateBlock::Replacement(vec![replacement.clone()]))
            );
            assert_eq!(model.start_update(), None);
        }
    }

    #[test]
    fn a_failed_check_says_so_and_can_be_tried_again() {
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        model.checked(
            ticket.number,
            Err(PacmanError::Failed {
                code: Some(1),
                stderr: "error: x".to_string(),
            }),
        );
        assert!(
            matches!(model.phase(), Phase::Failed { text } if text.title == "Tidewise couldn't check for updates")
        );
        assert!(model.check().is_some());
        // Whatever failed, the title is the same; pacman's own words are in the technical line.
        let ticket = model.check().map(|t| t.number);
        assert_eq!(ticket, None);
        model.cancel();
        let ticket = model.check().unwrap();
        model.checked(
            ticket.number,
            Err(PacmanError::NotFound {
                program: "/usr/bin/pacman".into(),
            }),
        );
        assert!(
            matches!(model.phase(), Phase::Failed { text } if text.title == "Tidewise couldn't check for updates")
        );
    }

    #[test]
    fn the_note_about_older_lists_is_kept_for_the_review() {
        let note = ListsNote {
            why: NotFresh::Failed,
            age_days: Some(3),
        };
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        model.checked(
            ticket.number,
            Ok((UpdateLookup::Plan(Box::new(plan(&["zsh"]))), Some(note))),
        );
        assert_eq!(model.lists_note(), Some(note));
        assert!(!model.lists_changed());
    }

    #[test]
    fn update_starts_the_helper_once_and_nothing_can_leave_it() {
        let (mut model, number) = updating(&["zsh"]);
        assert!(matches!(model.phase(), Phase::Updating(_)));
        assert_eq!(model.start_update(), None);
        assert_eq!(model.check(), None);
        model.cancel();
        assert!(matches!(model.phase(), Phase::Updating(_)));
        model.job_event(
            number,
            Event::Progress(Progress {
                phase: Stage::Installing,
                current: 1,
                total: 1,
            }),
        );
        let Phase::Updating(running) = model.phase() else {
            panic!("{:?}", model.phase());
        };
        assert_eq!(running.job.install_percent(), None, "one package");
    }

    #[test]
    fn a_closed_password_window_goes_back_to_the_review() {
        let (mut model, number) = updating(&["zsh"]);
        let ended = model.job_ended(number, JobEnd::PromptClosed);
        assert!(!ended.may_have_changed);
        assert!(matches!(model.phase(), Phase::Review(_)));
        assert!(model.prompt_was_closed());
        assert!(model.start_update().is_some());
        assert!(!model.prompt_was_closed());
    }

    #[test]
    fn a_finished_update_keeps_its_notices_and_asks_for_a_restart_after_a_kernel() {
        for (names, restart) in [(&["zsh", "linux"][..], true), (&["zsh"][..], false)] {
            let (mut model, number) = updating(names);
            model.job_event(number, Event::Notice(Notice::PackagesNotInstalled(1)));
            let ended = model.job_ended(number, JobEnd::Finished(Outcome::Ok));
            assert!(ended.may_have_changed);
            assert_eq!(
                *model.phase(),
                Phase::Updated {
                    notices: vec![Notice::PackagesNotInstalled(1)],
                    restart,
                }
            );
        }
    }

    #[test]
    fn changed_lists_start_a_new_check_that_says_so() {
        let (mut model, number) = updating(&["zsh"]);
        let ended = model.job_ended(
            number,
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
        );
        let ticket = ended.check.unwrap();
        assert_eq!(ticket.why, RefreshWhy::AfterRefusal);
        assert_eq!(*model.phase(), Phase::Checking);
        model.checked(ticket.number, found(plan(&["zsh", "vim"])));
        assert!(matches!(model.phase(), Phase::Review(_)));
        assert!(model.lists_changed());
        // Only that review says it.
        let job = model.start_update().unwrap();
        model.job_ended(job.number, JobEnd::PromptClosed);
        assert!(!model.lists_changed());
    }

    #[test]
    fn after_any_other_refusal_the_next_check_refreshes_as_after_a_refusal() {
        let (mut model, number) = updating(&["zsh"]);
        let ended = model.job_ended(
            number,
            JobEnd::Finished(Outcome::Error(ErrorKind::ProviderNotChosen)),
        );
        assert_eq!(ended.check, None);
        assert!(matches!(model.phase(), Phase::UpdateFailed(_)));
        assert_eq!(model.check().unwrap().why, RefreshWhy::AfterRefusal);
        model.cancel();
        assert_eq!(model.check().unwrap().why, RefreshWhy::Opening);
    }

    #[test]
    fn a_failed_update_keeps_the_last_step_it_was_on() {
        let (mut model, number) = updating(&["zsh"]);
        model.job_event(number, Event::Step(Step::GettingLists));
        let kind = ErrorKind::HelperStopped(StopReason::KilledBySignal);
        model.job_ended(number, JobEnd::Finished(Outcome::Error(kind)));
        let Phase::UpdateFailed(JobFailure::Ended { step, .. }) = model.phase() else {
            panic!("{:?}", model.phase());
        };
        assert_eq!(*step, Some(Step::GettingLists));
    }

    #[test]
    fn events_and_ends_of_another_job_are_ignored() {
        let (mut model, number) = updating(&["zsh"]);
        let ended = model.job_ended(number + 1, JobEnd::HelperMissing);
        assert_eq!(ended, Ended::default());
        model.job_event(number + 1, Event::Notice(Notice::PackagesRemoved(1)));
        let Phase::Updating(running) = model.phase() else {
            panic!("{:?}", model.phase());
        };
        assert!(running.job.notices.is_empty());
    }

    #[test]
    fn a_job_is_running_from_the_start_of_the_update_to_its_end() {
        let mut model = reviewing(UpdatePlan {
            items: vec![item("zsh")],
            ..UpdatePlan::default()
        });
        assert!(!model.job_running());
        let job = model.start_update().unwrap();
        assert!(model.job_running());
        model.job_ended(job.number, JobEnd::Finished(Outcome::Ok));
        assert!(!model.job_running());
    }

    fn found_running() -> Reattached {
        let text = include_str!("../../../tests/fixtures/helper-status/running.json");
        let status = tidewise_helper_protocol::parse_status(text.as_bytes()).unwrap();
        next(None, Answer::Watch(Box::new(status)), "0")
            .now
            .unwrap()
    }

    fn busy() -> Reattached {
        next(None, Answer::OtherProgram, "0").now.unwrap()
    }

    #[test]
    fn a_watched_update_cannot_be_left_or_replaced_and_counts_as_running() {
        let mut model = UpdateModel::new();
        let serial = model.focus_serial();
        assert!(model.show_reattached(found_running()));
        assert_ne!(model.focus_serial(), serial);
        assert!(model.job_running());
        assert_eq!(model.check(), None);
        assert_eq!(model.start_update(), None);
        model.cancel();
        assert_eq!(model.reattached(), Some(&found_running()));
        // The same kind of card again keeps the focus where it is.
        let serial = model.focus_serial();
        assert!(model.show_reattached(found_running()));
        assert_eq!(model.focus_serial(), serial);
        model.job_tick(3);
        model.toggle_details();
        let Some(Reattached::Watching(watching)) = model.reattached() else {
            panic!("{:?}", model.phase());
        };
        assert!(watching.job.live.details_open());
    }

    #[test]
    fn a_busy_card_can_be_left() {
        let mut model = UpdateModel::new();
        assert!(model.show_reattached(busy()));
        assert!(!model.job_running());
        model.cancel();
        assert_eq!(*model.phase(), Phase::Closed);
        assert!(model.show_reattached(busy()));
        assert_eq!(model.take_reattached(), Some(busy()));
        assert_eq!(*model.phase(), Phase::Closed);
    }

    #[test]
    fn a_card_never_replaces_what_the_user_is_doing() {
        let (mut model, _) = updating(&["zsh"]);
        assert!(!model.show_reattached(busy()));
        assert!(matches!(model.phase(), Phase::Updating(_)));
        let mut model = reviewing(plan(&["zsh"]));
        assert!(!model.show_reattached(busy()));
        assert_eq!(model.take_reattached(), None);
        assert!(matches!(model.phase(), Phase::Review(_)));
    }
}
