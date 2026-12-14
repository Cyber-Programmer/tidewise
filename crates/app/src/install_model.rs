//! View model for the install screens (WBS 6.2): what is being installed, the questions the resolver asked, the
//! answers so far, and which resolve is running. Plain Rust, no Slint, no threads, no clock. It never runs pacman;
//! it hands out `Ticket`s and is handed the answers.
//!
//! One resolve runs at a time, like the search model: a ticket asked for while another runs waits, a newer waiting
//! ticket replaces an older one, and an answer is used only if its number is the one wanted.

use crate::error_words::{Doing, ErrorText, error_text};
use crate::helper_request::{RequestError, install_request};
use crate::helper_run::JobEnd;
use crate::job::{Job, JobFailure, JobTicket};
use crate::reattach::{LockAge, Reattached};
use crate::update_check::ListsNote;
use tidewise_helper_protocol::{ErrorKind, Event, Field, Notice, Outcome, Reason};
use tidewise_pacman::{
    Blocker, GroupAnswer, InstallDecision, InstallPlan, PackageRef, PacmanError, ProviderAnswer,
    Question, Resolution, ResolveInput,
};

/// What the user asked to install (from Search). The answers are kept apart, in `Step`s.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request {
    pub targets: Vec<PackageRef>,
    pub groups: Vec<String>,
}

/// One resolve to run: the number says which wish the answer belongs to.
/// The most packages Tidewise installs in one go: the helper's own limit (`validate`), so the card never offers a
/// choice the helper would refuse.
pub const MAX_AT_ONCE: usize = tidewise_helper_protocol::MAX_TARGETS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub number: u64,
    pub input: ResolveInput,
    /// The first resolve of an install first asks whether the system needs updating (`pacman -Qu`).
    pub check_lists: bool,
}

/// What the worker of a ticket is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkStage {
    /// Fetching the app's own copy of the package lists (the first resolve after a boot downloads them all).
    GettingLists,
    /// Asking pacman: what is waiting, and what this install needs.
    DryRun,
}

/// What a worker found out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkAnswer {
    /// `pacman -Qu` says updates are waiting: the resolver was not run.
    MustUpdate,
    Resolved(Resolution),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Closed,
    /// A resolve is wanted.
    Working,
    /// A question is shown (`steps[current]`).
    Asking,
    /// The system must be updated first.
    Stale,
    Blocked(Vec<Blocker>),
    Failed {
        text: ErrorText,
        can_retry: bool,
    },
    /// Every question is answered; 6.3 shows the review.
    Ready(Box<InstallPlan>),
    /// The helper is running (or the password window is open). Nothing here can stop it.
    Installing(Box<Installing>),
    /// The helper said it worked.
    Installed {
        notices: Vec<Notice>,
    },
    InstallFailed(JobFailure),
    /// An install this app did not start (WBS 6.25b).
    Reattached(Box<Reattached>),
}

/// The running install: its plan (for the way back when the password window is closed) and the helper run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installing {
    pub plan: InstallPlan,
    pub job: Job,
}

/// The user's answer to one question, changed while it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Draft {
    /// The chosen candidate.
    Provider(usize),
    /// One flag per group member, in the question's order. Installed members are never ticked.
    Members(Vec<bool>),
    /// Installed, same version: leave it or reinstall.
    Installed { reinstall: bool },
    /// Installed, another version than the repository's: it is left out; there is nothing to choose.
    Differs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The resolve call that asked it (`ResolveInput::round`).
    pub round: u32,
    pub question: Question,
    pub draft: Draft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// Still on the install screen.
    Stayed,
    /// Back to Search.
    Closed,
}

#[derive(Debug, Default)]
pub struct InstallModel {
    /// Continue was pressed with more members ticked than `MAX_AT_ONCE` (see `limit_pressed`).
    limit_pressed: bool,
    phase: Phase,
    request: Request,
    steps: Vec<Step>,
    current: usize,
    last_number: u64,
    /// How many packages the confirmed list of the last run had.
    listed: usize,
    wanted: Option<u64>,
    running: Option<Ticket>,
    pending: Option<Ticket>,
    slow: bool,
    getting_lists: bool,
    focus_serial: u32,
    lists_note: Option<ListsNote>,
    /// The review says that the password window was closed.
    prompt_closed: bool,
    /// The review a failure card can go back to: only after a refusal whose text says "Go back".
    way_back: Option<Box<InstallPlan>>,
    /// What was known about pacman's `db.lck` when the last job ended (WBS 6.22): the words of a `DatabaseLocked`
    /// refusal depend on it.
    lock_age: LockAge,
}

impl Draft {
    /// The answer a question starts with: pacman's own choice, every missing member, "leave it".
    fn first_for(question: &Question) -> Self {
        match question {
            Question::ChooseProvider { default, .. } => Self::Provider(*default),
            Question::ChooseGroupMembers { members, .. } => Self::Members(
                members
                    .iter()
                    .map(|member| member.installed_version.is_none())
                    .collect(),
            ),
            Question::AlreadyInstalled {
                differs_without_update: true,
                ..
            } => Self::Differs,
            Question::AlreadyInstalled { .. } => Self::Installed { reinstall: false },
        }
    }
}

impl InstallModel {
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

    pub fn is_open(&self) -> bool {
        self.phase != Phase::Closed
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn is_slow(&self) -> bool {
        self.slow
    }

    /// Changes whenever a new card is shown, so the window can move the focus to it.
    pub fn focus_serial(&self) -> u32 {
        self.focus_serial
    }

    fn refocus(&mut self) {
        self.focus_serial = self.focus_serial.wrapping_add(1);
    }

    /// The input for the next resolve: the request plus every answer given so far.
    pub fn input(&self) -> ResolveInput {
        let mut input = ResolveInput {
            targets: self.request.targets.clone(),
            groups: self.request.groups.clone(),
            ..ResolveInput::default()
        };
        for step in &self.steps {
            match (&step.question, &step.draft) {
                (
                    Question::ChooseProvider {
                        name, candidates, ..
                    },
                    Draft::Provider(index),
                ) => {
                    if let Some(candidate) = candidates.get(*index) {
                        input.provider_answers.push(ProviderAnswer {
                            dependency: name.clone(),
                            chosen: candidate.package.clone(),
                        });
                    }
                }
                (Question::ChooseGroupMembers { group, members }, Draft::Members(ticked)) => {
                    input.group_answers.push(GroupAnswer {
                        group: group.clone(),
                        members: members
                            .iter()
                            .zip(ticked)
                            .filter(|(_, on)| **on)
                            .map(|(member, _)| member.package.clone())
                            .collect(),
                    });
                }
                (
                    Question::AlreadyInstalled { target, .. },
                    Draft::Installed { reinstall: true },
                ) => input.reinstall.push(target.clone()),
                (Question::AlreadyInstalled { target, .. }, _) => {
                    input.targets.retain(|other| other != target);
                }
                _ => {}
            }
        }
        // The first resolve is round 0; after answers, the round after the newest one asked.
        input.round = self
            .steps
            .iter()
            .map(|s| s.round)
            .max()
            .map_or(0, |r| r + 1);
        input
    }

    /// Wants a resolve of `input()`. One runs at a time: with one running, the new ticket waits (and replaces
    /// an older waiting one).
    fn start(&mut self, check_lists: bool) -> Option<Ticket> {
        self.last_number += 1;
        let ticket = Ticket {
            number: self.last_number,
            input: self.input(),
            check_lists,
        };
        self.wanted = Some(ticket.number);
        self.slow = false;
        self.getting_lists = false;
        self.phase = Phase::Working;
        self.refocus();
        if self.running.is_some() {
            self.pending = Some(ticket);
            None
        } else {
            self.running = Some(ticket.clone());
            Some(ticket)
        }
    }

    fn begin(&mut self, request: Request, check_lists: bool) -> Option<Ticket> {
        if self.is_installing() {
            return None;
        }
        self.prompt_closed = false;
        self.limit_pressed = false;
        self.way_back = None;
        self.request = request;
        self.steps.clear();
        self.current = 0;
        self.lists_note = None;
        self.start(check_lists)
    }

    /// Install this package. `Some(ticket)`: start the worker now; `None`: it waits for the running one.
    pub fn open(&mut self, target: PackageRef) -> Option<Ticket> {
        self.begin(
            Request {
                targets: vec![target],
                groups: Vec::new(),
            },
            true,
        )
    }

    /// Install a whole group (from "Install group…" in Search, WBS 6.12).
    pub fn open_group(&mut self, group: &str) -> Option<Ticket> {
        self.begin(
            Request {
                targets: Vec::new(),
                groups: vec![group.to_string()],
            },
            true,
        )
    }

    /// Replaces the answer of the question shown. An earlier round's answer that really changes makes the
    /// later rounds out of date: their questions and answers go, and the resolver asks again.
    fn change(&mut self, draft: Draft) {
        if self.phase != Phase::Asking {
            return;
        }
        let Some(step) = self.steps.get_mut(self.current) else {
            return;
        };
        if step.draft == draft {
            return;
        }
        step.draft = draft;
        let round = step.round;
        self.steps.retain(|other| other.round <= round);
        if self
            .members_ticked()
            .is_none_or(|count| count <= MAX_AT_ONCE)
        {
            self.limit_pressed = false;
        }
    }

    /// Picks candidate `index` of the provider question shown, or the option of an installed-package question
    /// (0 = leave it, 1 = reinstall).
    pub fn choose(&mut self, index: usize) {
        let Some(step) = self.steps.get(self.current) else {
            return;
        };
        let draft = match &step.question {
            Question::ChooseProvider { candidates, .. } if index < candidates.len() => {
                Draft::Provider(index)
            }
            Question::AlreadyInstalled {
                differs_without_update: false,
                ..
            } if index <= 1 => Draft::Installed {
                reinstall: index == 1,
            },
            _ => return,
        };
        self.change(draft);
    }

    /// Flips one member of the group question shown. Installed members cannot be ticked.
    pub fn toggle(&mut self, index: usize) {
        let Some(Step {
            question: Question::ChooseGroupMembers { members, .. },
            draft: Draft::Members(ticked),
            ..
        }) = self.steps.get(self.current)
        else {
            return;
        };
        if members
            .get(index)
            .is_none_or(|member| member.installed_version.is_some())
        {
            return;
        }
        let mut ticked = ticked.clone();
        if let Some(flag) = ticked.get_mut(index) {
            *flag = !*flag;
        }
        self.change(Draft::Members(ticked));
    }

    fn set_all_members(&mut self, on: bool) {
        let Some(Step {
            question: Question::ChooseGroupMembers { members, .. },
            ..
        }) = self.steps.get(self.current)
        else {
            return;
        };
        let ticked = members
            .iter()
            .map(|member| on && member.installed_version.is_none())
            .collect();
        self.change(Draft::Members(ticked));
    }

    /// How many members are ticked on the group question shown, or `None` when another question is shown.
    pub fn members_ticked(&self) -> Option<usize> {
        match &self.steps.get(self.current)?.draft {
            Draft::Members(ticked) => Some(ticked.iter().filter(|on| **on).count()),
            _ => None,
        }
    }

    /// Continue was pressed with more members ticked than `MAX_AT_ONCE`: the card then says how many to untick.
    /// It stays so until the ticks are down to the limit, or the question is left.
    pub fn limit_pressed(&self) -> bool {
        self.limit_pressed
    }

    pub fn select_all(&mut self) {
        self.set_all_members(true);
    }

    pub fn select_none(&mut self) {
        self.set_all_members(false);
    }

    /// Can the question shown be left with its answer? No members ticked, or the only package asked for left
    /// out, give nothing to go on with.
    pub fn can_go_on(&self) -> bool {
        let Some(step) = self.steps.get(self.current) else {
            return false;
        };
        match (&step.draft, &step.question) {
            (Draft::Members(ticked), _) => ticked.iter().any(|on| *on),
            (Draft::Differs, Question::AlreadyInstalled { target, .. }) => {
                // Leaving out the one package asked for would leave nothing to install.
                !(self.request.groups.is_empty()
                    && self.request.targets.as_slice() == std::slice::from_ref(target))
            }
            _ => true,
        }
    }

    /// Whether the provider question shown was answered with something else than pacman's default. pacman's later
    /// questions were asked under its default, so they may not be its questions any more.
    pub fn left_pacmans_default(&self) -> bool {
        matches!(
            self.steps.get(self.current),
            Some(Step {
                question: Question::ChooseProvider { default, .. },
                draft: Draft::Provider(picked),
                ..
            }) if picked != default
        )
    }

    /// The primary button of a question: the next question, or after the last one (or an answer that is not pacman's
    /// default) a new resolve.
    pub fn go_on(&mut self) -> Option<Ticket> {
        if self.phase != Phase::Asking || !self.can_go_on() {
            return None;
        }
        // More members ticked than the helper takes at once: stay, and let the card say how many to untick.
        if self
            .members_ticked()
            .is_some_and(|count| count > MAX_AT_ONCE)
        {
            self.limit_pressed = true;
            return None;
        }
        if self.left_pacmans_default() {
            let current = self.current;
            let mut index = 0;
            self.steps.retain(|step| {
                let keep =
                    index <= current || !matches!(step.question, Question::ChooseProvider { .. });
                index += 1;
                keep
            });
        }
        if self.current + 1 < self.steps.len() {
            self.current += 1;
            self.refocus();
            return None;
        }
        self.start(false)
    }

    /// Stops wanting a resolve. A worker that is running finishes unseen.
    fn drop_wanted(&mut self) {
        self.wanted = None;
        self.pending = None;
        self.slow = false;
    }

    /// The secondary button: one question back, or out of the install screen. A wanted resolve is dropped.
    pub fn back(&mut self) -> Back {
        self.prompt_closed = false;
        self.limit_pressed = false;
        match self.phase {
            Phase::Closed => Back::Closed,
            Phase::Installing(_) => Back::Stayed,
            Phase::Reattached(ref card) if card.job_running() => Back::Stayed,
            Phase::Reattached(_) => {
                self.cancel();
                Back::Closed
            }
            // "Back" to the review after the one refusal that asks for it; otherwise "Done" and "Close".
            Phase::Installed { .. } | Phase::InstallFailed(_) => match self.way_back.take() {
                Some(plan) => {
                    self.phase = Phase::Ready(plan);
                    self.refocus();
                    Back::Stayed
                }
                None => {
                    self.cancel();
                    Back::Closed
                }
            },
            Phase::Asking if self.current > 0 => {
                self.current -= 1;
                self.refocus();
                Back::Stayed
            }
            Phase::Asking => {
                self.cancel();
                Back::Closed
            }
            _ if self.steps.is_empty() => {
                self.cancel();
                Back::Closed
            }
            _ => {
                self.drop_wanted();
                self.current = self.steps.len() - 1;
                self.phase = Phase::Asking;
                self.refocus();
                Back::Stayed
            }
        }
    }

    /// Leaves the install screen, whatever it shows. A wanted resolve is dropped.
    pub fn cancel(&mut self) {
        if self.is_installing() {
            return;
        }
        self.prompt_closed = false;
        self.limit_pressed = false;
        self.way_back = None;
        self.drop_wanted();
        self.phase = Phase::Closed;
        self.request = Request::default();
        self.steps.clear();
        self.current = 0;
        self.refocus();
    }

    /// "Install cronie instead": starts again with the replacement.
    pub fn install_instead(&mut self) -> Option<Ticket> {
        let Phase::Blocked(blockers) = &self.phase else {
            return None;
        };
        let [Blocker::ReplacedBy { requested, by }] = blockers.as_slice() else {
            return None;
        };
        let [replacement] = by.as_slice() else {
            return None;
        };
        let mut request = self.request.clone();
        for target in &mut request.targets {
            if target == requested {
                target.clone_from(replacement);
            }
        }
        self.begin(request, false)
    }

    /// "Try again" after a failed resolve, and "Check again" after a failed install: that one starts the request
    /// afresh, because what failed may have changed what there is to ask.
    pub fn try_again(&mut self) -> Option<Ticket> {
        if matches!(self.phase, Phase::InstallFailed(_)) {
            let request = self.request.clone();
            return self.begin(request, true);
        }
        if matches!(
            self.phase,
            Phase::Failed {
                can_retry: true,
                ..
            }
        ) {
            self.start(false)
        } else {
            None
        }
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

    /// The review's Install button: `Some` means "start the helper now".
    pub fn start_install(&mut self) -> Option<JobTicket> {
        let Phase::Ready(plan) = &self.phase else {
            return None;
        };
        let plan = (**plan).clone();
        self.prompt_closed = false;
        self.refocus();
        match install_request(&plan) {
            Ok(request) => {
                self.last_number += 1;
                self.listed = plan.items.len();
                self.phase = Phase::Installing(Box::new(Installing {
                    plan,
                    job: Job::new(self.last_number),
                }));
                Some(JobTicket {
                    number: self.last_number,
                    request,
                })
            }
            Err(error) => {
                self.phase = Phase::InstallFailed(JobFailure::NotSent(error));
                None
            }
        }
    }

    /// Whether the helper is running (or its password window is open): closing the window then needs a word first.
    pub fn job_running(&self) -> bool {
        self.is_installing()
    }

    /// How many packages the confirmed list of the last run had.
    pub fn listed(&self) -> usize {
        self.listed
    }

    /// Once a second while the job runs; `now` in seconds since the helper's first word.
    pub fn job_tick(&mut self, now: u64) {
        match &mut self.phase {
            Phase::Installing(running) => running.job.live.tick(now),
            Phase::Reattached(card) => card.tick(now),
            _ => {}
        }
    }

    /// "Show details" / "Hide details" on the running card.
    pub fn toggle_details(&mut self) {
        match &mut self.phase {
            Phase::Installing(running) => running.job.live.toggle_details(),
            Phase::Reattached(card) => card.toggle_details(),
            _ => {}
        }
    }

    /// The helper has said something, so the password was given.
    pub fn job_heard(&self) -> bool {
        matches!(&self.phase, Phase::Installing(running) if running.job.live.heard())
    }

    /// One event of job `number`.
    pub fn job_event(&mut self, number: u64, event: Event) {
        if let Phase::Installing(running) = &mut self.phase
            && running.job.number == number
        {
            running.job.event(event);
        }
    }

    /// Job `number` is over. `true`: what is installed may have changed, so lists read before are old.
    pub fn job_ended(&mut self, number: u64, end: JobEnd) -> bool {
        let Phase::Installing(running) = &self.phase else {
            return false;
        };
        if running.job.number != number {
            return false;
        }
        // A result, or none at all, means pacman may have run. The other ends are all from before it.
        let may_have_changed = matches!(end, JobEnd::Finished(_) | JobEnd::NoResult { .. });
        self.way_back = matches!(
            end,
            JobEnd::Finished(Outcome::Error(ErrorKind::ProviderNotChosen))
        )
        .then(|| Box::new(running.plan.clone()));
        self.phase = match end {
            JobEnd::Finished(Outcome::Ok) => Phase::Installed {
                notices: running.job.notices.clone(),
            },
            JobEnd::PromptClosed => {
                self.prompt_closed = true;
                Phase::Ready(Box::new(running.plan.clone()))
            }
            end => Phase::InstallFailed(JobFailure::Ended {
                end,
                notices: running.job.notices.clone(),
                step: running.job.live.step(),
            }),
        };
        self.refocus();
        may_have_changed
    }

    /// A helper job is running: nothing may leave or replace this install (there is no stop).
    fn is_installing(&self) -> bool {
        match &self.phase {
            Phase::Installing(_) => true,
            Phase::Reattached(card) => card.job_running(),
            _ => false,
        }
    }

    /// The password window of the last try was closed.
    pub fn prompt_was_closed(&self) -> bool {
        self.prompt_closed
    }

    /// The failure card offers "Back" to the review.
    pub fn can_return_to_review(&self) -> bool {
        self.way_back.is_some()
    }

    /// What the lists check of ticket `number` has to say, before its answer is given to `done`.
    pub fn lists_checked(&mut self, number: u64, note: Option<ListsNote>) {
        if self.wanted == Some(number) {
            self.lists_note = note;
        }
    }

    /// Why this install was checked against older lists, if it was.
    pub fn lists_note(&self) -> Option<ListsNote> {
        self.lists_note
    }

    /// The worker of ticket `number` has moved on to `stage`. `true` if that is the resolve wanted now.
    pub fn stage(&mut self, number: u64, stage: WorkStage) -> bool {
        if self.wanted != Some(number) {
            return false;
        }
        self.getting_lists = stage == WorkStage::GettingLists;
        // "Longer than usual" is about the dry run: its clock starts again.
        self.slow = false;
        true
    }

    /// The resolve is waiting for the package lists to arrive.
    pub fn is_getting_lists(&self) -> bool {
        self.getting_lists
    }

    pub fn mark_slow(&mut self) {
        if self.wanted.is_some() && !self.getting_lists {
            self.slow = true;
        }
    }

    /// The worker answered the ticket `number`. An answer that is not the one wanted is dropped. Returns the
    /// waiting ticket to start next, if any.
    pub fn done(&mut self, number: u64, result: Result<WorkAnswer, PacmanError>) -> Option<Ticket> {
        let ticket = self.running.take()?;
        if ticket.number != number {
            self.running = Some(ticket);
            return None;
        }
        if self.wanted == Some(number) {
            self.wanted = None;
            self.slow = false;
            self.getting_lists = false;
            self.apply(ticket.input.round, result);
        }
        let next = self.pending.take();
        self.running.clone_from(&next);
        next
    }

    fn apply(&mut self, round: u32, result: Result<WorkAnswer, PacmanError>) {
        self.phase = match result {
            Ok(WorkAnswer::MustUpdate) => Phase::Stale,
            Ok(WorkAnswer::Resolved(Resolution::Ready(plan))) => {
                if matches!(plan.decision, InstallDecision::MustUpdateSystem { .. }) {
                    Phase::Stale
                } else if let Err(RequestError::Invalid(refused)) = install_request(&plan)
                    && refused.reason == Reason::TooMany
                {
                    // The helper would refuse this list as too long. Better to say so now than after the review.
                    too_many_in_plan(&plan, refused.field)
                } else {
                    Phase::Ready(Box::new(plan))
                }
            }
            Ok(WorkAnswer::Resolved(Resolution::NeedsAnswers(questions))) => {
                if questions.is_empty() {
                    failed(&PacmanError::Inconsistent {
                        reason: "pacman asked for answers but named no question",
                    })
                } else {
                    self.current = self.steps.len();
                    for question in questions {
                        self.steps.push(Step {
                            round,
                            draft: Draft::first_for(&question),
                            question,
                        });
                    }
                    Phase::Asking
                }
            }
            Ok(WorkAnswer::Resolved(Resolution::Blocked(blockers))) => Phase::Blocked(blockers),
            Err(error) => failed(&error),
        };
        self.refocus();
    }
}

/// A failed resolve. Bugs (a limit, a path, an answer that does not add up) are not worth a second try.
/// The stop card for a plan over one of the helper's limits (`validate`: too many targets, provider answers or
/// lines), found when the plan arrives. The card's own limit on the members should make the first of these
/// unreachable for a group; this is the safety net (review 6.4b R-08). Any other refusal is not handled here: it is
/// a bug, and is told as one when Install is pressed.
fn too_many_in_plan(plan: &InstallPlan, field: Field) -> Phase {
    let (list, count, most) = match field {
        Field::Targets => ("targets", plan.targets.len(), MAX_AT_ONCE),
        Field::Providers => (
            "providers",
            plan.providers.len(),
            tidewise_helper_protocol::MAX_PROVIDERS,
        ),
        // The last four are the cache clean's and the journal trim's, which no install plan has.
        Field::Transaction
        | Field::Keep
        | Field::OldVersions
        | Field::RemovedApps
        | Field::Files => (
            "transaction",
            plan.items.len(),
            tidewise_helper_protocol::MAX_TRANSACTION,
        ),
    };
    let technical = format!("request not sent: {list}: too many ({count}, at most {most})");
    let text = if field == Field::Targets {
        ErrorText {
            title: "Too many packages to install at once".to_string(),
            body: format!(
                "You chose {count} packages, and Tidewise installs up to {MAX_AT_ONCE} at once. \
                 Go back, untick at least {}, and install the rest afterwards.",
                count - MAX_AT_ONCE
            ),
            technical,
        }
    } else {
        ErrorText {
            title: "This is more than Tidewise can install at once".to_string(),
            body: "The list of packages this would install is longer than Tidewise's installer \
                   takes. Go back and choose fewer packages, and install the rest afterwards."
                .to_string(),
            technical,
        }
    };
    Phase::Failed {
        text,
        can_retry: false,
    }
}

fn failed(error: &PacmanError) -> Phase {
    let can_retry = !matches!(
        error,
        PacmanError::TooManyRounds { .. }
            | PacmanError::BadDbPath { .. }
            | PacmanError::Inconsistent { .. }
            | PacmanError::BadPackageRef { .. }
    );
    Phase::Failed {
        text: error_text(error, Doing::Resolving),
        can_retry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper_request::RequestError;
    use tidewise_helper_protocol::{Phase as Stage, Progress};
    use tidewise_pacman::{
        Candidate, GroupAnswer, GroupChoice, InstallDecision, PlanItem, ProviderAnswer, Role,
    };

    fn pkg(name: &str) -> PackageRef {
        PackageRef {
            repo: "extra".to_string(),
            name: name.to_string(),
        }
    }

    fn provider(dependency: &str, names: &[&str], default: usize) -> Question {
        Question::ChooseProvider {
            dependency: dependency.to_string(),
            name: dependency
                .split(['<', '>', '='])
                .next()
                .unwrap_or_default()
                .to_string(),
            needed_by: None,
            candidates: names
                .iter()
                .map(|name| Candidate {
                    package: pkg(name),
                    version: "1-1".to_string(),
                    description: format!("{name} description"),
                    provides: Vec::new(),
                })
                .collect(),
            default,
        }
    }

    fn group(name: &str, members: &[(&str, Option<&str>)]) -> Question {
        Question::ChooseGroupMembers {
            group: name.to_string(),
            members: members
                .iter()
                .map(|(member, installed)| GroupChoice {
                    package: pkg(member),
                    version: "2-1".to_string(),
                    installed_version: installed.map(str::to_string),
                })
                .collect(),
        }
    }

    fn installed(name: &str, differs: bool) -> Question {
        Question::AlreadyInstalled {
            target: pkg(name),
            installed_version: "1.0-1".to_string(),
            repo_version: if differs { "0.9-1" } else { "1.0-1" }.to_string(),
            differs_without_update: differs,
        }
    }

    fn plan(decision: InstallDecision) -> InstallPlan {
        InstallPlan {
            asked: true,
            decision,
            targets: vec![pkg("dbeaver")],
            providers: vec![ProviderAnswer {
                dependency: "java-runtime".to_string(),
                chosen: pkg("jre-openjdk"),
            }],
            items: vec![PlanItem {
                package: pkg("dbeaver"),
                version: "25-1".to_string(),
                role: Role::Target,
                installed_version: None,
                download_size: 100,
                installed_size: 200,
                installed_size_text: String::new(),
                current_size: None,
            }],
            download_total: 100,
            installed_total: 200,
        }
    }

    fn ready() -> Result<WorkAnswer, PacmanError> {
        Ok(WorkAnswer::Resolved(Resolution::Ready(plan(
            InstallDecision::Allowed { ignored: 0 },
        ))))
    }

    fn asks(questions: Vec<Question>) -> Result<WorkAnswer, PacmanError> {
        Ok(WorkAnswer::Resolved(Resolution::NeedsAnswers(questions)))
    }

    fn blocked(blockers: Vec<Blocker>) -> Result<WorkAnswer, PacmanError> {
        Ok(WorkAnswer::Resolved(Resolution::Blocked(blockers)))
    }

    /// A model with `dbeaver` opened and the first resolve answered with these questions.
    fn asking(questions: Vec<Question>) -> InstallModel {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        assert_eq!(model.done(ticket.number, asks(questions)), None);
        assert_eq!(*model.phase(), Phase::Asking);
        model
    }

    /// dbeaver reviewed and ready.
    fn reviewing() -> InstallModel {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(ticket.number, ready_with_provider());
        model
    }

    /// `plan()` with the provider in the list, as a real plan has it.
    fn ready_with_provider() -> Result<WorkAnswer, PacmanError> {
        let mut plan = plan(InstallDecision::Allowed { ignored: 0 });
        let mut provider = plan.items[0].clone();
        provider.package = pkg("jre-openjdk");
        plan.items.insert(0, provider);
        Ok(WorkAnswer::Resolved(Resolution::Ready(plan)))
    }

    fn installing() -> (InstallModel, u64) {
        let mut model = reviewing();
        let ticket = model.start_install().expect("a job");
        (model, ticket.number)
    }

    fn job(model: &InstallModel) -> &Job {
        match model.phase() {
            Phase::Installing(running) => &running.job,
            other => panic!("not installing: {other:?}"),
        }
    }

    fn step(stage: Stage, current: u32, total: u32) -> Event {
        Event::Progress(Progress {
            phase: stage,
            current,
            total,
        })
    }

    #[test]
    fn install_makes_the_request_from_the_reviewed_plan() {
        let mut model = reviewing();
        let ticket = model.start_install().expect("a job");
        assert_eq!(
            ticket.request.summary,
            "install extra/dbeaver with extra/jre-openjdk (2 packages)"
        );
        assert_eq!(job(&model).progress, None);
        assert_eq!(job(&model).install_percent(), None);
        // One at a time.
        assert_eq!(model.start_install(), None);
    }

    #[test]
    fn install_does_nothing_before_the_review() {
        let mut model = InstallModel::new();
        assert_eq!(model.start_install(), None);
        model.open(pkg("dbeaver"));
        assert_eq!(model.start_install(), None);
        assert_eq!(*model.phase(), Phase::Working);
    }

    #[test]
    fn a_plan_the_helper_would_refuse_is_never_sent() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        // The provider is named but not in the list: `validate` refuses it.
        model.done(ticket.number, ready());
        assert_eq!(model.start_install(), None);
        assert!(matches!(
            model.phase(),
            Phase::InstallFailed(JobFailure::NotSent(RequestError::Invalid(_)))
        ));
    }

    #[test]
    fn installing_has_its_own_percentage_and_progress_never_goes_back() {
        let (mut model, number) = installing();
        let percent = |model: &mut InstallModel, event| {
            model.job_event(number, event);
            job(model).install_percent()
        };
        assert_eq!(percent(&mut model, step(Stage::Checking, 0, 2)), None);
        assert_eq!(percent(&mut model, step(Stage::Downloading, 2, 2)), None);
        assert_eq!(percent(&mut model, step(Stage::Installing, 0, 2)), None);
        assert_eq!(percent(&mut model, step(Stage::Installing, 1, 2)), Some(0));
        assert_eq!(percent(&mut model, step(Stage::Installing, 0, 2)), Some(0));
        assert_eq!(percent(&mut model, step(Stage::Downloading, 0, 2)), Some(0));
        assert_eq!(percent(&mut model, step(Stage::Installing, 1, 9)), Some(0));
        assert_eq!(percent(&mut model, step(Stage::Installing, 9, 2)), Some(50));
        assert_eq!(percent(&mut model, step(Stage::Hooks, 0, 0)), None);
        assert_eq!(
            job(&model).progress,
            Some(Progress {
                phase: Stage::Hooks,
                current: 0,
                total: 0
            })
        );
    }

    #[test]
    fn events_of_another_job_are_ignored() {
        let (mut model, number) = installing();
        model.job_event(number + 1, step(Stage::Installing, 1, 1));
        model.job_ended(number + 1, JobEnd::Finished(Outcome::Ok));
        assert_eq!(job(&model).progress, None);
    }

    #[test]
    fn finished_ok_is_installed_and_keeps_the_notices() {
        let (mut model, number) = installing();
        model.job_event(number, Event::Notice(Notice::AuditEntryNotWritten));
        model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        assert_eq!(
            *model.phase(),
            Phase::Installed {
                notices: vec![Notice::AuditEntryNotWritten]
            }
        );
        // Late events change nothing.
        model.job_event(number, step(Stage::Hooks, 0, 0));
        assert!(matches!(model.phase(), Phase::Installed { .. }));
        assert_eq!(model.back(), Back::Closed);
        assert!(!model.is_open());
    }

    #[test]
    fn a_closed_password_window_goes_back_to_the_same_review_and_says_so_once() {
        let mut model = reviewing();
        let before = model.phase().clone();
        let ticket = model.start_install().expect("a job");
        model.job_ended(ticket.number, JobEnd::PromptClosed);
        assert_eq!(*model.phase(), before);
        assert!(model.prompt_was_closed());
        // The next try forgets it.
        assert!(model.start_install().is_some());
        assert!(!model.prompt_was_closed());
        // And so does leaving the card.
        let (mut model, number) = installing();
        model.job_ended(number, JobEnd::PromptClosed);
        model.back();
        assert!(!model.prompt_was_closed());
    }

    #[test]
    fn every_other_end_is_a_failure_card() {
        for end in [
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
            JobEnd::NotAuthorised {
                stderr: String::new(),
            },
            JobEnd::HelperMissing,
            JobEnd::NoResult {
                exit: None,
                unreadable: 0,
                stderr: String::new(),
            },
        ] {
            let (mut model, number) = installing();
            model.job_ended(number, end.clone());
            assert_eq!(
                *model.phase(),
                Phase::InstallFailed(JobFailure::Ended {
                    end,
                    notices: Vec::new(),
                    step: None
                })
            );
            assert_eq!(model.back(), Back::Closed);
        }
    }

    #[test]
    fn a_failed_install_keeps_the_notices_that_came_first() {
        let (mut model, number) = installing();
        model.job_event(number, Event::Notice(Notice::PackagesRemoved(3)));
        let end = JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked));
        model.job_ended(number, end.clone());
        assert_eq!(
            *model.phase(),
            Phase::InstallFailed(JobFailure::Ended {
                end,
                notices: vec![Notice::PackagesRemoved(3)],
                step: None
            })
        );
    }

    #[test]
    fn a_failed_install_keeps_the_last_step_it_was_on() {
        let (mut model, number) = installing();
        let step = tidewise_helper_protocol::Step::ReadingDetails;
        model.job_event(number, Event::Step(step));
        model.job_ended(number, JobEnd::HelperMissing);
        let Phase::InstallFailed(JobFailure::Ended { step: kept, .. }) = model.phase() else {
            panic!("{:?}", model.phase());
        };
        assert_eq!(*kept, Some(step));
    }

    #[test]
    fn only_an_end_that_may_have_changed_the_system_asks_for_a_new_list() {
        let changed = |end: JobEnd| {
            let (mut model, number) = installing();
            model.job_ended(number, end)
        };
        assert!(changed(JobEnd::Finished(Outcome::Ok)));
        assert!(changed(JobEnd::Finished(Outcome::Error(
            ErrorKind::TransactionChanged
        ))));
        assert!(changed(JobEnd::NoResult {
            exit: None,
            unreadable: 0,
            stderr: String::new()
        }));
        for end in [
            JobEnd::PromptClosed,
            JobEnd::HelperMissing,
            JobEnd::NotAuthorised {
                stderr: String::new(),
            },
            JobEnd::NoPolkitAgent {
                stderr: String::new(),
            },
            JobEnd::HelperRefusedToStart {
                stderr: String::new(),
            },
            JobEnd::CouldNotProtectJob {
                stderr: String::new(),
            },
            JobEnd::CouldNotStart {
                reason: String::new(),
            },
        ] {
            assert!(!changed(end.clone()), "{end:?}");
        }
        let (mut model, number) = installing();
        assert!(!model.job_ended(number + 1, JobEnd::Finished(Outcome::Ok)));
    }

    fn refused(kind: ErrorKind) -> (InstallModel, Phase) {
        let mut model = reviewing();
        let review = model.phase().clone();
        let job = model.start_install().expect("a job");
        model.job_ended(job.number, JobEnd::Finished(Outcome::Error(kind)));
        (model, review)
    }

    #[test]
    fn a_provider_nobody_chose_can_go_back_to_the_review() {
        // Its fixed text says "Go back and choose again".
        let (mut model, review) = refused(ErrorKind::ProviderNotChosen);
        assert!(model.can_return_to_review());
        assert_eq!(model.back(), Back::Stayed);
        assert_eq!(*model.phase(), review);
        assert!(!model.can_return_to_review());
        // From the review, back goes on as always.
        assert_eq!(model.back(), Back::Closed);
    }

    #[test]
    fn other_failures_have_no_way_back_and_close() {
        let (mut model, _) = refused(ErrorKind::TransactionChanged);
        assert!(!model.can_return_to_review());
        assert_eq!(model.back(), Back::Closed);
    }

    #[test]
    fn a_way_back_is_forgotten_with_its_install() {
        let (mut model, _) = refused(ErrorKind::ProviderNotChosen);
        model.try_again().expect("a resolve");
        assert!(!model.can_return_to_review());
        let (mut model, _) = refused(ErrorKind::ProviderNotChosen);
        model.cancel();
        assert!(!model.can_return_to_review());
    }

    #[test]
    fn nothing_leaves_or_replaces_a_running_install() {
        let (mut model, number) = installing();
        assert_eq!(model.back(), Back::Stayed);
        model.cancel();
        assert_eq!(model.open(pkg("sl")), None);
        assert_eq!(model.open_group("plasma"), None);
        assert_eq!(model.try_again(), None);
        assert_eq!(job(&model).number, number);
        assert_eq!(model.request().targets, [pkg("dbeaver")]);
    }

    #[test]
    fn check_again_after_a_failure_starts_the_same_request_afresh() {
        let mut model = asking(vec![provider("java-runtime", &["a", "b"], 0)]);
        let ticket = model.go_on().unwrap();
        model.done(ticket.number, ready_with_provider());
        let job = model.start_install().expect("a job");
        model.job_ended(job.number, JobEnd::HelperMissing);
        let again = model.try_again().expect("a resolve");
        assert!(again.check_lists);
        assert_eq!(again.input.targets, [pkg("dbeaver")]);
        assert!(again.input.provider_answers.is_empty());
        assert_eq!(again.input.round, 0);
        assert!(model.steps().is_empty());
        assert_eq!(*model.phase(), Phase::Working);
    }

    #[test]
    fn a_new_model_is_closed() {
        let model = InstallModel::new();
        assert!(!model.is_open());
        assert_eq!(*model.phase(), Phase::Closed);
    }

    #[test]
    fn opening_asks_for_a_first_ticket_that_checks_the_lists() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        assert_eq!(ticket.number, 1);
        assert!(ticket.check_lists);
        assert_eq!(ticket.input.targets, [pkg("dbeaver")]);
        assert_eq!(ticket.input.round, 0);
        assert!(ticket.input.groups.is_empty());
        assert_eq!(*model.phase(), Phase::Working);
        assert_eq!(model.request().targets, [pkg("dbeaver")]);
    }

    #[test]
    fn opening_a_group_asks_about_the_group() {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        assert_eq!(ticket.input.groups, ["plasma"]);
        assert!(ticket.input.targets.is_empty());
    }

    #[test]
    fn waiting_updates_means_the_system_must_be_updated_first() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(ticket.number, Ok(WorkAnswer::MustUpdate));
        assert_eq!(*model.phase(), Phase::Stale);
    }

    #[test]
    fn a_plan_that_needs_an_update_is_the_same_card() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        let stale = InstallDecision::MustUpdateSystem {
            count: 3,
            ignored: 0,
        };
        let answer = Ok(WorkAnswer::Resolved(Resolution::Ready(plan(stale))));
        model.done(ticket.number, answer);
        assert_eq!(*model.phase(), Phase::Stale);
    }

    #[test]
    fn a_plan_that_is_allowed_is_ready() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(ticket.number, ready());
        assert!(matches!(model.phase(), Phase::Ready(p) if p.items.len() == 1));
    }

    #[test]
    fn blockers_are_kept_for_the_screen() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        let blockers = vec![Blocker::NotFound(vec!["dbeaver".to_string()])];
        model.done(ticket.number, blocked(blockers.clone()));
        assert_eq!(*model.phase(), Phase::Blocked(blockers));
    }

    #[test]
    fn a_pacman_failure_can_be_tried_again_but_a_bug_cannot() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        let failed = PacmanError::Failed {
            code: Some(1),
            stderr: "boom".to_string(),
        };
        model.done(ticket.number, Err(failed));
        assert!(
            matches!(model.phase(), Phase::Failed { can_retry: true, text }
            if text.title == "pacman couldn't work out what to install")
        );
        let ticket = model.try_again().unwrap();
        assert_eq!(ticket.number, 2);
        assert!(!ticket.check_lists);
        model.done(ticket.number, Err(PacmanError::TooManyRounds { limit: 5 }));
        assert!(matches!(
            model.phase(),
            Phase::Failed {
                can_retry: false,
                ..
            }
        ));
        assert_eq!(model.try_again(), None);
    }

    #[test]
    fn questions_become_steps_that_start_at_pacmans_default() {
        let model = asking(vec![
            provider("java-runtime", &["jre-openjdk", "jre21-openjdk"], 1),
            group("plasma", &[("kwin", None), ("kate", Some("1-1"))]),
            installed("zsh", false),
            installed("vlc", true),
        ]);
        let drafts: Vec<&Draft> = model.steps().iter().map(|s| &s.draft).collect();
        assert_eq!(
            drafts,
            [
                &Draft::Provider(1),
                &Draft::Members(vec![true, false]),
                &Draft::Installed { reinstall: false },
                &Draft::Differs,
            ]
        );
        assert_eq!(model.current(), 0);
        assert!(model.steps().iter().all(|s| s.round == 0));
    }

    #[test]
    fn the_input_holds_every_answer_given() {
        let mut model = asking(vec![
            provider("java-runtime", &["jre-openjdk", "jre21-openjdk"], 0),
            group(
                "plasma",
                &[("kwin", None), ("kate", Some("1-1")), ("konsole", None)],
            ),
        ]);
        model.choose(1);
        model.go_on();
        model.toggle(2);
        let input = model.input();
        assert_eq!(input.targets, [pkg("dbeaver")]);
        assert_eq!(
            input.provider_answers,
            [ProviderAnswer {
                dependency: "java-runtime".to_string(),
                chosen: pkg("jre21-openjdk"),
            }]
        );
        assert_eq!(
            input.group_answers,
            [GroupAnswer {
                group: "plasma".to_string(),
                members: vec![pkg("kwin")],
            }]
        );
        assert_eq!(input.round, 1);
    }

    #[test]
    fn leaving_an_installed_package_removes_it_and_reinstalling_names_it() {
        let mut model = asking(vec![installed("dbeaver", false)]);
        // "Leave it as it is" is the starting answer
        assert!(model.input().targets.is_empty());
        assert!(model.input().reinstall.is_empty());
        // choose(0) = leave it, choose(1) = reinstall
        model.choose(1);
        assert_eq!(model.input().reinstall, [pkg("dbeaver")]);
        assert_eq!(model.input().targets, [pkg("dbeaver")]);
        model.choose(0);
        assert!(model.input().targets.is_empty());
        assert!(model.input().reinstall.is_empty());
    }

    #[test]
    fn an_installed_package_of_another_version_is_left_out() {
        let model = asking(vec![installed("dbeaver", true)]);
        assert!(model.input().targets.is_empty());
    }

    #[test]
    fn next_goes_through_the_steps_and_sends_one_resolve_after_the_last() {
        let mut model = asking(vec![
            provider("a", &["a1", "a2"], 0),
            provider("b", &["b1", "b2"], 0),
        ]);
        assert_eq!(model.go_on(), None);
        assert_eq!(model.current(), 1);
        let ticket = model.go_on().unwrap();
        assert_eq!(ticket.number, 2);
        assert!(!ticket.check_lists);
        assert_eq!(ticket.input.round, 1);
        assert_eq!(ticket.input.provider_answers.len(), 2);
        assert_eq!(*model.phase(), Phase::Working);
    }

    #[test]
    fn a_new_round_adds_steps_after_the_answered_ones() {
        let mut model = asking(vec![provider("a", &["a1", "a2"], 0)]);
        let ticket = model.go_on().unwrap();
        model.done(
            ticket.number,
            asks(vec![
                provider("b", &["b1", "b2"], 1),
                provider("c", &["c1", "c2"], 0),
            ]),
        );
        assert_eq!(*model.phase(), Phase::Asking);
        assert_eq!(model.steps().len(), 3);
        assert_eq!(model.current(), 1);
        let rounds: Vec<u32> = model.steps().iter().map(|s| s.round).collect();
        assert_eq!(rounds, [0, 1, 1]);
    }

    #[test]
    fn going_back_keeps_the_answers() {
        let mut model = asking(vec![
            provider("a", &["a1", "a2"], 0),
            provider("b", &["b1", "b2"], 0),
        ]);
        model.choose(1);
        model.go_on();
        assert_eq!(model.back(), Back::Stayed);
        assert_eq!(model.current(), 0);
        assert_eq!(model.steps()[0].draft, Draft::Provider(1));
    }

    #[test]
    fn back_on_the_first_question_leaves_the_install() {
        let mut model = asking(vec![provider("a", &["a1", "a2"], 0)]);
        assert_eq!(model.back(), Back::Closed);
        assert!(!model.is_open());
    }

    #[test]
    fn changing_an_earlier_answer_drops_the_later_rounds() {
        let mut model = asking(vec![provider("a", &["a1", "a2"], 0)]);
        let ticket = model.go_on().unwrap();
        model.done(ticket.number, asks(vec![provider("b", &["b1", "b2"], 0)]));
        model.choose(1);
        assert_eq!(model.steps().len(), 2);
        // back to round 0, change the answer: the round-1 step and its answer are gone
        model.back();
        model.choose(1);
        assert_eq!(model.steps().len(), 1);
        assert_eq!(model.input().provider_answers.len(), 1);
        assert_eq!(model.input().round, 1);
    }

    #[test]
    fn repeating_an_answer_keeps_the_later_rounds() {
        let mut model = asking(vec![provider("a", &["a1", "a2"], 0)]);
        let ticket = model.go_on().unwrap();
        model.done(ticket.number, asks(vec![provider("b", &["b1", "b2"], 0)]));
        model.back();
        model.choose(0);
        assert_eq!(model.steps().len(), 2);
    }

    #[test]
    fn a_group_cannot_continue_with_no_members_ticked() {
        let mut model = asking(vec![group("plasma", &[("kwin", None), ("kate", None)])]);
        model.select_none();
        assert_eq!(model.steps()[0].draft, Draft::Members(vec![false, false]));
        assert_eq!(model.go_on(), None);
        assert_eq!(*model.phase(), Phase::Asking);
        model.select_all();
        assert_eq!(model.steps()[0].draft, Draft::Members(vec![true, true]));
        assert!(model.go_on().is_some());
    }

    #[test]
    fn installed_members_are_never_ticked() {
        let mut model = asking(vec![group(
            "plasma",
            &[("kwin", Some("1-1")), ("kate", None)],
        )]);
        model.toggle(0);
        model.select_all();
        assert_eq!(model.steps()[0].draft, Draft::Members(vec![false, true]));
        model.toggle(1);
        assert_eq!(model.steps()[0].draft, Draft::Members(vec![false, false]));
    }

    #[test]
    fn the_only_target_of_another_version_has_no_way_on() {
        let mut model = asking(vec![installed("dbeaver", true)]);
        assert_eq!(model.go_on(), None);
        assert_eq!(*model.phase(), Phase::Asking);
    }

    #[test]
    fn leaving_out_a_package_that_is_not_the_only_target_still_goes_on() {
        // dbeaver is the request; the question is about another package (say a dependency's installed copy)
        let model = asking(vec![
            installed("vlc", true),
            provider("a", &["a1", "a2"], 0),
        ]);
        assert!(model.can_go_on());
    }

    #[test]
    fn an_answer_for_an_old_ticket_is_ignored() {
        let mut model = InstallModel::new();
        let first = model.open(pkg("dbeaver")).unwrap();
        model.cancel();
        assert!(!model.is_open());
        // asked again while the first still runs: it waits
        assert_eq!(model.open(pkg("vlc")), None);
        // the first one finishes; its answer is dropped, and the waiting one starts
        let second = model.done(first.number, ready()).unwrap();
        assert_eq!(second.input.targets, [pkg("vlc")]);
        assert_eq!(*model.phase(), Phase::Working);
    }

    #[test]
    fn a_second_ticket_waits_while_one_runs() {
        let mut model = InstallModel::new();
        let first = model.open(pkg("a")).unwrap();
        assert_eq!(model.open(pkg("b")), None);
        assert_eq!(first.number, 1);
        // the running one is still the only one that ran
        let waiting = model.done(first.number, ready());
        assert_eq!(waiting.map(|t| t.number), Some(2));
    }

    #[test]
    fn a_third_ticket_replaces_the_waiting_second() {
        let mut model = InstallModel::new();
        let first = model.open(pkg("a")).unwrap();
        assert_eq!(model.open(pkg("b")), None);
        assert_eq!(model.open(pkg("c")), None);
        let next = model.done(first.number, ready()).unwrap();
        assert_eq!(next.number, 3);
        assert_eq!(next.input.targets, [pkg("c")]);
        // never two at once: nothing else waits
        assert_eq!(model.done(next.number, ready()), None);
    }

    #[test]
    fn an_answer_that_is_not_running_changes_nothing() {
        let mut model = InstallModel::new();
        let first = model.open(pkg("a")).unwrap();
        assert_eq!(model.done(99, ready()), None);
        assert_eq!(*model.phase(), Phase::Working);
        model.done(first.number, ready());
        assert!(matches!(model.phase(), Phase::Ready(_)));
        // a second answer for the same ticket is ignored
        model.done(first.number, Ok(WorkAnswer::MustUpdate));
        assert!(matches!(model.phase(), Phase::Ready(_)));
    }

    #[test]
    fn going_back_while_working_drops_the_answer() {
        let mut model = asking(vec![provider("a", &["a1", "a2"], 0)]);
        let ticket = model.go_on().unwrap();
        assert_eq!(model.back(), Back::Stayed);
        assert_eq!(*model.phase(), Phase::Asking);
        assert_eq!(model.current(), 0);
        model.done(ticket.number, ready());
        assert_eq!(*model.phase(), Phase::Asking);
    }

    #[test]
    fn back_from_a_result_returns_to_the_last_question_or_leaves() {
        let mut model = asking(vec![provider("a", &["a1", "a2"], 0)]);
        let ticket = model.go_on().unwrap();
        model.done(ticket.number, ready());
        assert_eq!(model.back(), Back::Stayed);
        assert_eq!(*model.phase(), Phase::Asking);
        assert_eq!(model.current(), 0);

        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(ticket.number, ready());
        assert_eq!(model.back(), Back::Closed);
        assert!(!model.is_open());
    }

    #[test]
    fn install_instead_starts_again_with_the_replacement() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("cron")).unwrap();
        let blockers = vec![Blocker::ReplacedBy {
            requested: pkg("cron"),
            by: vec![pkg("cronie")],
        }];
        model.done(ticket.number, blocked(blockers));
        let ticket = model.install_instead().unwrap();
        assert_eq!(ticket.input.targets, [pkg("cronie")]);
        assert_eq!(ticket.input.round, 0);
        assert!(!ticket.check_lists);
        assert_eq!(model.request().targets, [pkg("cronie")]);
        assert!(model.steps().is_empty());
    }

    #[test]
    fn install_instead_needs_exactly_one_replacement() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("cron")).unwrap();
        let blockers = vec![Blocker::ReplacedBy {
            requested: pkg("cron"),
            by: vec![pkg("cronie"), pkg("fcron")],
        }];
        model.done(ticket.number, blocked(blockers));
        assert_eq!(model.install_instead(), None);
    }

    #[test]
    fn slow_counts_only_while_a_resolve_is_wanted() {
        let mut model = InstallModel::new();
        model.mark_slow();
        assert!(!model.is_slow());
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.mark_slow();
        assert!(model.is_slow());
        model.done(ticket.number, ready());
        assert!(!model.is_slow());
    }

    /// VM 6.8 (WBS 6.29): the first review after a boot waits 30 to 54 s for the lists. That wait has its own limit and
    /// its own words, so it is not "longer than usual"; the dry run after it can be.
    #[test]
    fn getting_the_lists_is_a_stage_of_its_own_and_is_never_called_slow() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        assert!(!model.is_getting_lists());
        assert!(model.stage(ticket.number, WorkStage::GettingLists));
        assert!(model.is_getting_lists());
        model.mark_slow();
        assert!(!model.is_slow());
        assert!(model.stage(ticket.number, WorkStage::DryRun));
        assert!(!model.is_getting_lists());
        model.mark_slow();
        assert!(model.is_slow());
    }

    #[test]
    fn a_stage_of_an_older_resolve_is_ignored_and_none_outlives_its_resolve() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        assert!(!model.stage(ticket.number + 1, WorkStage::GettingLists));
        assert!(!model.is_getting_lists());
        assert!(model.stage(ticket.number, WorkStage::GettingLists));
        model.done(ticket.number, ready());
        assert!(!model.is_getting_lists());
        assert!(!model.stage(ticket.number, WorkStage::GettingLists));

        // A new wish while the old worker still runs: its late stage does not count.
        let ticket = model.open(pkg("vlc")).unwrap();
        assert!(model.stage(ticket.number, WorkStage::GettingLists));
        assert!(model.open(pkg("mpv")).is_none());
        assert!(!model.is_getting_lists());
        assert!(!model.stage(ticket.number, WorkStage::GettingLists));
    }

    #[test]
    fn every_new_card_moves_the_focus() {
        let mut model = InstallModel::new();
        let start = model.focus_serial();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        let working = model.focus_serial();
        assert_ne!(start, working);
        model.done(
            ticket.number,
            asks(vec![
                provider("a", &["a1", "a2"], 0),
                provider("b", &["b1", "b2"], 0),
            ]),
        );
        let first = model.focus_serial();
        assert_ne!(working, first);
        model.go_on();
        assert_ne!(first, model.focus_serial());
    }

    fn note(why: tidewise_pacman::NotFresh) -> ListsNote {
        ListsNote {
            why,
            age_days: Some(2),
        }
    }

    #[test]
    fn the_lists_note_is_kept_while_this_install_is_open_and_gone_with_the_next() {
        let mut model = InstallModel::new();
        let first = model.open(pkg("dbeaver")).expect("starts at once");
        assert_eq!(model.lists_note(), None);
        let busy = note(tidewise_pacman::NotFresh::Busy);
        model.lists_checked(first.number, Some(busy));
        model.done(first.number, Ok(WorkAnswer::MustUpdate));
        assert_eq!(model.lists_note(), Some(busy));
        model.open(pkg("cronie"));
        assert_eq!(model.lists_note(), None);
    }

    #[test]
    fn a_note_from_a_ticket_nobody_wants_any_more_is_dropped() {
        let mut model = InstallModel::new();
        let first = model.open(pkg("dbeaver")).expect("starts at once");
        model.open(pkg("cronie"));
        model.lists_checked(first.number, Some(note(tidewise_pacman::NotFresh::Failed)));
        assert_eq!(model.lists_note(), None);
    }

    // ---- one question at a time (WBS 6.20b) -------------------------------------------------------------------

    fn two_of_pacmans_questions() -> InstallModel {
        asking(vec![
            provider("a", &["a1", "a2"], 0),
            provider("b", &["b1", "b2"], 0),
        ])
    }

    /// pacman asked both at once, the second one under its default for the first: keeping the default keeps it.
    #[test]
    fn keeping_pacmans_default_shows_the_next_question_without_asking_pacman_again() {
        let mut model = two_of_pacmans_questions();
        assert!(!model.left_pacmans_default());
        assert_eq!(model.go_on(), None);
        assert_eq!(model.current(), 1);
        let ticket = model.go_on().expect("a resolve after the last one");
        assert_eq!(ticket.input.provider_answers.len(), 2);
    }

    /// Anything else, and pacman's later questions may not be its questions any more.
    #[test]
    fn another_answer_asks_pacman_again_and_drops_its_later_questions() {
        let mut model = two_of_pacmans_questions();
        model.choose(1);
        assert!(model.left_pacmans_default());
        let ticket = model.go_on().expect("a resolve at once");
        assert_eq!(model.steps().len(), 1);
        assert_eq!(
            ticket.input.provider_answers,
            [ProviderAnswer {
                dependency: "a".to_string(),
                chosen: pkg("a2"),
            }]
        );
        assert_eq!(ticket.input.round, 1);
    }

    /// The request carries the name, not pacman's words with a version rule.
    #[test]
    fn an_answer_names_the_dependency_without_its_version() {
        let mut model = asking(vec![provider("java-runtime>=21", &["a", "b"], 0)]);
        let ticket = model.go_on().unwrap();
        assert_eq!(ticket.input.provider_answers[0].dependency, "java-runtime");
    }

    fn found(status_change: impl Fn(&mut tidewise_helper_protocol::JobStatus)) -> Reattached {
        use crate::reattach::{Answer, next};
        let text = include_str!("../../../tests/fixtures/helper-status/running.json");
        let mut status = tidewise_helper_protocol::parse_status(text.as_bytes()).unwrap();
        status_change(&mut status);
        next(None, Answer::Watch(Box::new(status)), "0")
            .now
            .unwrap()
    }

    #[test]
    fn a_watched_install_keeps_the_screen_until_it_is_over() {
        let mut model = InstallModel::new();
        assert!(model.show_reattached(found(|_| {})));
        assert!(model.is_open());
        assert!(model.job_running());
        let target = tidewise_pacman::PackageRef {
            repo: "extra".to_string(),
            name: "go".to_string(),
        };
        assert_eq!(model.open(target), None);
        assert_eq!(model.open_group("base-devel"), None);
        assert_eq!(model.start_install(), None);
        assert_eq!(model.back(), Back::Stayed);
        model.cancel();
        assert!(model.reattached().is_some());
        model.job_tick(2);
        model.toggle_details();
        let Some(Reattached::Watching(watching)) = model.reattached() else {
            panic!("{:?}", model.phase());
        };
        assert!(watching.job.live.details_open());
        assert!(model.take_reattached().is_some());
        assert!(!model.is_open());
    }

    #[test]
    fn a_finished_card_closes_with_back_and_never_replaces_a_wish_of_the_user() {
        use crate::reattach::{Answer, next};
        let Reattached::Watching(watching) = found(|_| {}) else {
            panic!("watching");
        };
        let over = next(Some(Reattached::Watching(watching)), Answer::Normal, "0")
            .now
            .unwrap();
        let mut model = InstallModel::new();
        assert!(model.show_reattached(over.clone()));
        assert!(!model.job_running());
        assert_eq!(model.back(), Back::Closed);
        assert!(!model.is_open());

        let target = tidewise_pacman::PackageRef {
            repo: "extra".to_string(),
            name: "go".to_string(),
        };
        model.open(target);
        assert!(!model.show_reattached(over));
        assert_eq!(*model.phase(), Phase::Working);
    }

    // ---- the limit of one install (WBS 6.12, review 6.4b R-08) ----

    /// A group question with `count` members, none installed, shown.
    fn asking_group(count: usize) -> InstallModel {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        let names: Vec<String> = (0..count).map(|i| format!("pkg{i}")).collect();
        let members: Vec<(&str, Option<&str>)> =
            names.iter().map(|name| (name.as_str(), None)).collect();
        assert_eq!(
            model.done(ticket.number, asks(vec![group("plasma", &members)])),
            None
        );
        assert_eq!(*model.phase(), Phase::Asking);
        model
    }

    #[test]
    fn the_limit_is_the_helpers_own() {
        assert_eq!(MAX_AT_ONCE, 100);
    }

    #[test]
    fn at_the_limit_continue_goes_on() {
        let mut model = asking_group(MAX_AT_ONCE);
        assert!(model.go_on().is_some());
        assert_eq!(*model.phase(), Phase::Working);
        assert!(!model.limit_pressed());
    }

    #[test]
    fn over_the_limit_continue_stays_enabled_does_not_go_on_and_remembers_it_was_pressed() {
        let mut model = asking_group(MAX_AT_ONCE + 1);
        assert!(model.can_go_on());
        assert!(!model.limit_pressed());
        assert_eq!(model.go_on(), None);
        assert_eq!(*model.phase(), Phase::Asking);
        assert!(model.limit_pressed());
        assert!(model.can_go_on());
    }

    #[test]
    fn unticking_down_to_the_limit_clears_it_and_continue_goes_on() {
        let mut model = asking_group(MAX_AT_ONCE + 1);
        model.go_on();
        assert!(model.limit_pressed());
        model.toggle(0);
        assert!(!model.limit_pressed());
        assert!(model.go_on().is_some());
    }

    #[test]
    fn select_none_and_back_and_cancel_clear_it_and_select_all_does_not_set_it() {
        let mut model = asking_group(MAX_AT_ONCE + 5);
        model.go_on();
        model.select_none();
        assert!(!model.limit_pressed());
        model.select_all();
        assert!(!model.limit_pressed());
        model.go_on();
        assert!(model.limit_pressed());
        assert_eq!(model.back(), Back::Closed);
        assert!(!model.limit_pressed());

        let mut model = asking_group(MAX_AT_ONCE + 5);
        model.go_on();
        model.cancel();
        assert!(!model.limit_pressed());
    }

    #[test]
    fn a_plan_with_more_targets_than_the_helper_takes_is_a_stop_not_a_review() {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        let mut big = plan(InstallDecision::Allowed { ignored: 0 });
        big.targets = (0..=MAX_AT_ONCE).map(|i| pkg(&format!("pkg{i}"))).collect();
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::Ready(big))),
        );
        assert!(
            matches!(
                model.phase(),
                Phase::Failed { can_retry: false, text }
                    if text.title == "Too many packages to install at once"
                        && text.body == "You chose 101 packages, and Tidewise installs up to 100 at once. \
                                         Go back, untick at least 1, and install the rest afterwards."
            ),
            "{:?}",
            model.phase()
        );
    }
}
