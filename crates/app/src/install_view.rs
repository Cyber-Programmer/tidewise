//! Turns the `InstallModel` into the exact words and flags the install screen shows (WBS 6.2).
//! No Slint types here, so every string the window displays is unit-tested. Words follow the design boards
//! "M2 Install flow" and "M4 Install questions".

use crate::error_words::{Doing, error_text, error_view};
use crate::failure_words::{
    AFTER_UNKNOWN_RESULT, CANNOT_PROTECT_JOB, CHECK_LOCK_IN_USE, NO_POLKIT_AGENT, NOT_ASKED,
    NOT_AUTHORISED, REPORT, Screen, Title, failure_words, nothing_installed, notice_line,
    stop_words, unknown_result_words,
};
use crate::helper_run::JobEnd;
use crate::install_model::{Draft, InstallModel, MAX_AT_ONCE, Phase, Step};
use crate::job::{Job, JobFailure};
use crate::job_view::{
    CHECK_SKIPPED_LINE, CHECK_SKIPPED_TITLE, CONFIRM_NOTE, JobKind, JobPanel, RESTART_UNCONFIRMED,
    check_note, job_card,
};
use crate::reattach::{LockAge, Over, Reattached, transaction_of};
use crate::reattach_view::{
    busy_words, finished_body, finished_title, local_time, ran_while_closed, still_running,
};
use crate::size_text::{format_size, split_size};
use crate::update_check::ListsNote;
use crate::update_words::{RESTART_LINE, needs_restart};
use tidewise_helper_protocol::{Action, Notice, Outcome};
use tidewise_pacman::{
    Blocker, Candidate, InstallPlan, NotFresh, PackageRef, PacmanError, PlanItem, Question, Role,
};

const UNCHANGED: &str = "Nothing was installed and nothing on your system changed.";

/// Which card fills the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardKind {
    #[default]
    Closed,
    /// "Working out what ‹name› needs…"
    Working,
    /// "Your system needs updating first"
    Stale,
    /// Radio list of providers.
    Provider,
    /// Checkbox list of group members.
    Members,
    /// Already installed, same version: leave or reinstall.
    Choice,
    /// Installed version differs from the repository's: left out.
    Differs,
    /// Blocked or failed: amber words.
    Alert,
    /// The review: the exact list pacman would install (WBS 6.3).
    Review,
    /// The helper is running, or the password window is open (WBS 6.4b).
    Progress,
    /// The helper said it worked.
    Done,
}

/// Where one stage of an install stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StageState {
    Done,
    Now,
    #[default]
    Later,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StageView {
    pub label: String,
    pub state: StageState,
    /// Shown on the right instead of the state in words, if not empty ("3.1 MB").
    pub detail: String,
}

/// One choice in a radio or checkbox list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OptionView {
    pub label: String,
    /// A version, shown small and monospaced next to the label.
    pub meta: String,
    pub detail: String,
    /// "pacman's default", or empty.
    pub tag: String,
    pub checked: bool,
    /// For a group member: its position among ALL the group's members (installed ones included, which have no row).
    /// The model's `toggle` takes this number, not the row's.
    pub member: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ButtonView {
    pub label: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstalledRow {
    pub name: String,
    pub version: String,
}

/// One of the three figures at the top of the review.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TileView {
    pub label: String,
    pub number: String,
    pub unit: String,
    /// `number` is a sentence, not a figure: it is drawn smaller and may wrap.
    pub words: bool,
}

/// One package of the review list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewRow {
    pub name: String,
    pub version: String,
    /// Why it is in the list.
    pub why: String,
    pub size: String,
    /// The user asked for it or picked it.
    pub bold: bool,
}

/// Which element takes the keyboard focus when a card appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusTarget {
    /// The radio group, or the first checkbox.
    List,
    #[default]
    Primary,
    Secondary,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstallView {
    pub open: bool,
    /// The amber note of a done card when the helper could not check what was removed (WBS 7.7), or empty.
    pub check_note: String,
    /// "Install dbeaver"
    pub heading: String,
    /// What follows "Search ›" in the breadcrumb.
    pub crumb: String,
    /// Which of Choose / Review / Install is current (0 or 1 in 6.2).
    pub current_pill: usize,
    pub kind: CardKind,
    /// Over the title: that this job was found, not started, here.
    pub status_line: String,
    /// "Question 2 of 3", or empty with one question.
    pub step_text: String,
    /// One per question: 0 answered, 1 shown, 2 to come. Empty with one question.
    pub dots: Vec<i32>,
    /// The title in three pieces: the middle one is shown monospaced (a dependency name).
    pub title_before: String,
    pub title_mono: String,
    pub title_after: String,
    pub body: String,
    /// Reads aloud before the options: "Question 2 of 3. …".
    pub group_label: String,
    pub options: Vec<OptionView>,
    /// "5 of 5 selected · 3 already installed"
    pub selection_text: String,
    /// An amber note under the count while more members are ticked than one install takes (WBS 6.12), or empty.
    pub limit_note: String,
    pub show_select_buttons: bool,
    pub installed_heading: String,
    pub installed_rows: Vec<InstalledRow>,
    /// A monospaced block that explains the card (versions, what was needed).
    pub code_lines: Vec<String>,
    /// Commands the card names, each shown on a line of its own with a Copy button (WBS 6.22).
    pub commands: Vec<String>,
    /// Words that follow the command rows (WBS 6.7b), or empty.
    pub after_commands: String,
    pub primary: Option<ButtonView>,
    pub secondary: Option<ButtonView>,
    /// "Nothing was installed and nothing on your system changed.", or empty.
    pub unchanged: String,
    /// "This is taking longer than usual.", or empty.
    pub slow_note: String,
    /// A line under the buttons (the stale card's terminal hint).
    pub hint: String,
    /// Said when the updates check could only use older lists, or empty.
    pub lists_note: String,
    /// "Report problems at …", or empty.
    pub report: String,
    /// The review's three figures.
    pub tiles: Vec<TileView>,
    /// The review's list, in pacman's order.
    pub rows: Vec<ReviewRow>,
    /// A line under the buttons that says why the primary one is off, or empty.
    pub primary_note: String,
    /// Behind the "Technical details" toggle.
    pub technical: Vec<String>,
    /// The progress card's four stages.
    pub stages: Vec<StageView>,
    /// 0 to 100, for the progress bar.
    pub percent: u8,
    /// "42 %", or empty before the helper has said anything.
    pub percent_text: String,
    /// No real percentage is known: the bar moves instead.
    pub indeterminate: bool,
    /// What the running card says under the bar.
    pub panel: JobPanel,
    /// The review only: what to know before the password is asked.
    pub confirm_note: String,
    /// The done card has something to warn about: a warning mark instead of the check mark.
    pub attention: bool,
    pub focus_serial: u32,
    pub focus: FocusTarget,
}

pub fn install_view(model: &InstallModel) -> InstallView {
    if !model.is_open() {
        return InstallView::default();
    }
    if let Some(card) = model.reattached() {
        return reattached(card, model.focus_serial());
    }
    let label = request_label(model);
    let mut view = InstallView {
        open: true,
        heading: format!("Install {label}"),
        crumb: label.clone(),
        focus_serial: model.focus_serial(),
        ..InstallView::default()
    };
    match model.phase() {
        Phase::Closed => {}
        Phase::Working => {
            view.kind = CardKind::Working;
            view.title_before = format!("Working out what {label} needs…");
            view.body = if model.is_getting_lists() {
                "Getting the latest package lists, to check whether your system needs updating first. After a restart \
                 this can take up to a minute. Nothing is installed yet."
            } else {
                "Asking pacman for a dry run. Nothing is installed yet."
            }
            .to_string();
            if model.is_slow() {
                view.slow_note = "This is taking longer than usual.".to_string();
            }
            view.secondary = button("Cancel", true);
        }
        Phase::Asking => {
            if let Some(step) = model.steps().get(model.current()) {
                asking(&mut view, model, step, &label);
            }
        }
        Phase::Stale => {
            view.kind = CardKind::Stale;
            view.title_before = "Your system needs updating first".to_string();
            view.body = format!(
                "Arch only supports adding apps to an up-to-date system. \
                 Installing {label} alone could break other apps."
            );
            view.primary = button("Update system", true);
            view.secondary = button(back_label(model), true);
            view.hint = format!(
                "Tidewise can't update and install in one go yet. Update your system first, then \
                 install {label}."
            );
        }
        Phase::Blocked(blockers) => blocked(&mut view, model, blockers),
        Phase::Failed { text, can_retry } => {
            view.kind = CardKind::Alert;
            view.title_before.clone_from(&text.title);
            view.body.clone_from(&text.body);
            view.technical = vec![text.technical.clone()];
            view.unchanged = UNCHANGED.to_string();
            view.report = error_view(text).report;
            if *can_retry {
                view.primary = button("Try again", true);
            }
            view.secondary = button(back_label(model), true);
        }
        Phase::Ready(plan) => review(&mut view, model, plan, &label),
        Phase::Installing(running) => progress(&mut view, &running.job, &running.plan, &label),
        Phase::Installed { notices } => installed(&mut view, model, notices, &label),
        // Handled above.
        Phase::Reattached(_) => {}
        Phase::InstallFailed(failure) => {
            install_failed(&mut view, failure, &label, model.listed(), model.lock_age());
            if model.can_return_to_review() {
                view.secondary = button("Back", true);
            }
        }
    }
    // What the updates check said belongs to the question and review cards, not to what happened afterwards.
    if !matches!(
        model.phase(),
        Phase::Installing(_) | Phase::Installed { .. } | Phase::InstallFailed(_)
    ) {
        view.lists_note = model.lists_note().map(lists_note).unwrap_or_default();
    }
    if matches!(model.phase(), Phase::Ready(plan) if !plan.asked) {
        if !view.lists_note.is_empty() {
            view.lists_note.push(' ');
        }
        view.lists_note.push_str(NOT_ASKED);
    }
    view.focus = match view.kind {
        CardKind::Provider | CardKind::Choice | CardKind::Review => FocusTarget::List,
        CardKind::Members if !view.options.is_empty() => FocusTarget::List,
        _ => match &view.primary {
            Some(primary) if primary.enabled => FocusTarget::Primary,
            _ => FocusTarget::Secondary,
        },
    };
    view
}

/// How old the lists are that the updates check had to use, and why no newer ones. No `fakeroot` (or no session
/// folder) is not a problem to report: only the age is said.
pub(crate) fn lists_note(note: ListsNote) -> String {
    let age = match note.age_days {
        None => "Checked with the package lists already on this computer.".to_string(),
        Some(0) => "Checked with the package lists updated today.".to_string(),
        Some(1) => "Checked with the package lists updated 1 day ago.".to_string(),
        Some(days) => format!("Checked with the package lists updated {days} days ago."),
    };
    match note.why {
        NotFresh::Unavailable => age,
        NotFresh::Busy => format!("{age} Another refresh of the package lists is still running."),
        NotFresh::Failed => format!("{age} Couldn't get newer ones."),
    }
}

fn button(label: &str, enabled: bool) -> Option<ButtonView> {
    Some(ButtonView {
        label: label.to_string(),
        enabled,
    })
}

/// "1 package", "5 packages".
fn packages(count: usize) -> String {
    if count == 1 {
        "1 package".to_string()
    } else {
        format!("{count} packages")
    }
}

/// "a", "a and b", "a, b and c".
fn names_text(names: &[String]) -> String {
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

fn spec(item: &PackageRef) -> String {
    format!("{}/{}", item.repo, item.name)
}

/// What the screen calls the thing being installed.
fn request_label(model: &InstallModel) -> String {
    let request = model.request();
    match (request.targets.as_slice(), request.groups.as_slice()) {
        ([only], []) => only.name.clone(),
        ([], [only]) => only.clone(),
        _ => packages(request.targets.len() + request.groups.len()),
    }
}

/// Where the secondary button of a result card goes: back to the last question, or out to the details.
fn back_label(model: &InstallModel) -> &'static str {
    if model.steps().is_empty() {
        "Back to details"
    } else {
        "Back"
    }
}

fn asking(view: &mut InstallView, model: &InstallModel, step: &Step, label: &str) {
    let total = model.steps().len();
    let current = model.current();
    // Another answer than pacman's default asks pacman again, so it is the last question of this round.
    let last = current + 1 == total || model.left_pacmans_default();
    let prefix = if total > 1 {
        view.step_text = format!("Question {} of {total}", current + 1);
        view.dots = (0..total)
            .map(|index| match index.cmp(&current) {
                std::cmp::Ordering::Less => 0,
                std::cmp::Ordering::Equal => 1,
                std::cmp::Ordering::Greater => 2,
            })
            .collect();
        format!("{}. ", view.step_text)
    } else {
        String::new()
    };
    view.secondary = button(if current == 0 { "Cancel" } else { "Back" }, true);
    let next = |text: String| button(if last { &text } else { "Next question" }, true);
    match (&step.question, &step.draft) {
        (
            Question::ChooseProvider {
                dependency,
                name,
                needed_by,
                candidates,
                default,
            },
            Draft::Provider(picked),
        ) => {
            view.kind = CardKind::Provider;
            let who = needed_by.as_deref().unwrap_or(label);
            let library = is_library(name);
            if library {
                // Lead with what it is for; the library's own name is a technical detail.
                view.title_before = match shared_name(name, candidates) {
                    // No article before a name that varies.
                    Some(common) => format!("{who} needs a library: {common}"),
                    None => format!("{who} needs a library that several packages offer"),
                };
                view.technical = vec![format!("pacman asks about: {dependency}")];
            } else {
                view.title_before = format!("{who} needs ");
                view.title_mono.clone_from(dependency);
            }
            view.body = "Pick one. Any of them works; if you're not sure, keep pacman's default."
                .to_string();
            let wanted = if library {
                "the library"
            } else {
                dependency.as_str()
            };
            view.group_label = format!("{prefix}Pick a package for {wanted}");
            view.options = candidates
                .iter()
                .enumerate()
                .map(|(index, candidate)| OptionView {
                    label: candidate.package.name.clone(),
                    meta: candidate.version.clone(),
                    detail: candidate.description.clone(),
                    tag: if index == *default {
                        "pacman's default".to_string()
                    } else {
                        String::new()
                    },
                    checked: index == *picked,
                    member: None,
                })
                .collect();
            let name = candidates
                .get(*picked)
                .map_or("this one", |candidate| candidate.package.name.as_str());
            view.primary = next(format!("Continue with {name}"));
        }
        (Question::ChooseGroupMembers { group, members }, Draft::Members(ticked)) => {
            view.kind = CardKind::Members;
            view.title_before = format!("{group} is a group of packages");
            view.group_label = format!("{prefix}Members to install");
            let missing = members
                .iter()
                .filter(|member| member.installed_version.is_none())
                .count();
            let have = members.len() - missing;
            for (position, (member, on)) in members.iter().zip(ticked).enumerate() {
                match &member.installed_version {
                    None => view.options.push(OptionView {
                        label: member.package.name.clone(),
                        meta: member.version.clone(),
                        checked: *on,
                        member: Some(position),
                        ..OptionView::default()
                    }),
                    Some(version) => view.installed_rows.push(InstalledRow {
                        name: member.package.name.clone(),
                        version: version.clone(),
                    }),
                }
            }
            if have > 0 {
                view.installed_heading = "Already installed, not installed again".to_string();
            }
            if missing == 0 {
                view.body = format!(
                    "Every member of {group} is already installed, so there is nothing to add."
                );
            } else {
                let count = ticked.iter().filter(|on| **on).count();
                view.body = if have > 0 {
                    "Choose the members to install. All you don't have yet start selected; members you already have \
                     stay as they are."
                } else {
                    "Choose the members to install. All of them start selected."
                }
                .to_string();
                view.selection_text = format!("{count} of {missing} selected");
                if count > MAX_AT_ONCE {
                    view.limit_note = if model.limit_pressed() {
                        format!(
                            "Untick at least {} to continue. You can install the rest afterwards.",
                            count - MAX_AT_ONCE
                        )
                    } else {
                        format!("Tidewise installs up to {MAX_AT_ONCE} packages at once.")
                    };
                }
                if have > 0 {
                    view.selection_text
                        .push_str(&format!(" · {have} already installed"));
                }
                view.show_select_buttons = true;
                view.primary = button(
                    &if last {
                        format!("Continue with {}", packages(count))
                    } else {
                        "Next question".to_string()
                    },
                    count > 0,
                );
            }
        }
        (
            Question::AlreadyInstalled {
                target,
                installed_version,
                repo_version,
                ..
            },
            Draft::Differs,
        ) => {
            view.kind = CardKind::Differs;
            let name = &target.name;
            view.title_before = format!("Your {name} is a different version from the repository's");
            view.body = format!(
                "You have {installed_version}; the repository has {repo_version}. \
                 Installing it would replace yours, so Tidewise leaves {name} out."
            );
            view.code_lines = vec![
                format!("{:<10} {name} {installed_version}", "installed"),
                format!("{:<10} {name} {repo_version}", target.repo),
            ];
            if model.can_go_on() {
                view.primary = button(&format!("Continue without {name}"), true);
            }
        }
        (
            Question::AlreadyInstalled {
                target,
                installed_version,
                ..
            },
            Draft::Installed { reinstall },
        ) => {
            view.kind = CardKind::Choice;
            let name = &target.name;
            view.title_before = format!("{name} is already installed");
            view.body = format!(
                "You have {installed_version}, the same version the repository has. \
                 There's usually nothing to do."
            );
            view.group_label = format!("{prefix}What to do with {name}");
            view.options = vec![
                OptionView {
                    label: "Leave it as it is".to_string(),
                    detail: format!("Recommended. {name} is not in the list."),
                    checked: !reinstall,
                    ..OptionView::default()
                },
                OptionView {
                    label: "Reinstall it".to_string(),
                    detail: "Writes the same version's files again. Useful if they were damaged."
                        .to_string(),
                    checked: *reinstall,
                    ..OptionView::default()
                },
            ];
            view.primary = next("Continue".to_string());
        }
        // A draft that does not belong to its question cannot happen; show nothing rather than guess.
        _ => {}
    }
}

/// The review: what `plan` would install, why each package is there, and what it costs.
fn review(view: &mut InstallView, model: &InstallModel, plan: &InstallPlan, label: &str) {
    view.kind = CardKind::Review;
    view.current_pill = 1;
    view.title_before = format!("Review: install {label}");
    view.body = "Nothing will be removed. This is the exact list pacman would install.".to_string();
    view.rows = plan
        .items
        .iter()
        .map(|item| review_row(model, item))
        .collect();
    let disk = disk_tile(&plan.items);
    view.technical = plan.items.iter().map(technical_item).collect();
    view.technical.push(format!(
        "The {} total is added up from pacman's rounded figures.",
        disk.label
    ));
    view.technical
        .push("pacman counts in MiB (1 MiB = 1,048,576 bytes)".to_string());
    view.tiles = vec![
        TileView {
            label: "Packages".to_string(),
            number: plan.items.len().to_string(),
            ..TileView::default()
        },
        download_tile(plan.download_total),
        disk,
    ];
    view.primary = button(&format!("Install {}", packages(plan.items.len())), true);
    view.confirm_note = CONFIRM_NOTE.to_string();
    if model.prompt_was_closed() {
        view.primary_note = "The password prompt was closed. Nothing was changed.".to_string();
    }
    view.secondary = button(back_label(model), true);
    view.hint = "Your desktop asks for your password once.".to_string();
}

/// The running job. There is no button: nothing here can stop it.
fn progress(view: &mut InstallView, job: &Job, plan: &InstallPlan, label: &str) {
    view.kind = CardKind::Progress;
    view.current_pill = 2;
    view.heading = format!("Installing {label}");
    let card = job_card(
        job,
        JobKind::Install,
        &plan.items,
        Some(plan.download_total),
    );
    view.title_before = card.title;
    view.body = card.body;
    view.hint = card.hint;
    view.stages = card.stages;
    view.percent = card.percent;
    view.percent_text = card.percent_text;
    view.indeterminate = card.indeterminate;
    view.panel = card.panel;
}

fn installed(view: &mut InstallView, model: &InstallModel, notices: &[Notice], label: &str) {
    let request = model.request();
    let mut several = request.targets.len() + request.groups.len() > 1;
    let from_group = ticked_from_group(model);
    let label = from_group
        .as_ref()
        .map_or(label, |(words, _)| words.as_str());
    if let Some((_, count)) = from_group {
        several = count > 1;
    }
    done_words(view, label, several, notices, model.listed());
    if !request.targets.is_empty() {
        view.primary = button("Show in Apps", true);
    }
    view.secondary = button("Done", true);
}

/// A group installed with some of its members left out (WBS 6.12, review 6.4b R-09): "3 packages from plasma" and
/// how many. `None` for anything else, and for a group whose every missing member was ticked: that one is "plasma".
fn ticked_from_group(model: &InstallModel) -> Option<(String, usize)> {
    let request = model.request();
    let [group] = request.groups.as_slice() else {
        return None;
    };
    if !request.targets.is_empty() {
        return None;
    }
    let (members, ticked) = model.steps().iter().find_map(|step| match step {
        Step {
            question: Question::ChooseGroupMembers { members, .. },
            draft: Draft::Members(ticked),
            ..
        } => Some((members, ticked)),
        _ => None,
    })?;
    let count = ticked.iter().filter(|on| **on).count();
    let missing = members
        .iter()
        .filter(|member| member.installed_version.is_none())
        .count();
    (count < missing).then(|| (format!("{} from {group}", packages(count)), count))
}

/// The done card without its buttons.
fn done_words(
    view: &mut InstallView,
    label: &str,
    several: bool,
    notices: &[Notice],
    listed: usize,
) {
    let is = if several { "are" } else { "is" };
    view.kind = CardKind::Done;
    view.current_pill = 2;
    // A package missing or gone is worth a warning; a journal entry that was not written is not.
    view.attention = notices.iter().any(|notice| {
        matches!(
            notice,
            Notice::PackagesNotInstalled(_) | Notice::PackagesRemoved(_)
        )
    });
    let skipped = notices.contains(&Notice::RemovalCheckSkipped);
    view.heading = if view.attention || skipped {
        "Install finished"
    } else {
        "Installed"
    }
    .to_string();
    view.check_note = check_note(notices);
    // That notice is the amber note; the others are lines of the body.
    let notices: Vec<&Notice> = notices
        .iter()
        .filter(|notice| **notice != Notice::RemovalCheckSkipped)
        .collect();
    if skipped {
        view.title_before = CHECK_SKIPPED_TITLE.to_string();
        let mut lines = vec![CHECK_SKIPPED_LINE.to_string()];
        lines.extend(
            notices
                .into_iter()
                .map(|notice| notice_line(notice, listed)),
        );
        view.body = lines.join("\n");
    } else if notices.is_empty() {
        view.title_before = format!("{label} {is} installed");
        view.body = format!("{label} {is} installed and ready to use.");
    } else {
        view.title_before = "The install finished".to_string();
        view.body = notices
            .into_iter()
            .map(|notice| notice_line(notice, listed))
            .collect::<Vec<_>>()
            .join("\n");
    }
}

/// An install this app did not start (WBS 6.25b). Nothing here acts on it.
fn reattached(card: &Reattached, focus_serial: u32) -> InstallView {
    let action = match card {
        Reattached::Watching(watching) => &watching.action,
        Reattached::Over(over) => &over.action,
        // A busy card about this user's install; the others are shown on the update screen.
        Reattached::Busy {
            action: Some(action),
            ..
        } => action,
        Reattached::Busy { action: None, .. } => return InstallView::default(),
    };
    let targets: Vec<String> = match action {
        Action::Install(install) => install.targets.iter().map(|t| t.name.clone()).collect(),
        Action::UpdateSystem(_)
        | Action::UpdateSystemAndInstall(_)
        | Action::Remove(_)
        | Action::CleanPackageCache(_)
        | Action::TrimJournal(_) => Vec::new(),
    };
    let label = names_text(&targets);
    let mut view = InstallView {
        open: true,
        heading: format!("Install {label}"),
        crumb: label.clone(),
        current_pill: 2,
        focus_serial,
        ..InstallView::default()
    };
    match card {
        Reattached::Watching(watching) => {
            view.kind = CardKind::Progress;
            view.heading = format!("Installing {label}");
            view.status_line = still_running(&watching.action, &local_time(watching.id.started_at));
            let card = job_card(&watching.job, JobKind::Install, &watching.items, None);
            view.title_before = card.title;
            view.body = card.body;
            view.hint = card.hint;
            view.stages = card.stages;
            view.percent = card.percent;
            view.percent_text = card.percent_text;
            view.indeterminate = card.indeterminate;
            view.panel = card.panel;
        }
        Reattached::Over(over) => ended(&mut view, over, &label, targets.len() > 1),
        Reattached::Busy { why, .. } => {
            let words = busy_words(*why);
            view.kind = CardKind::Alert;
            view.title_before = words.title.to_string();
            view.body = words.body.to_string();
            if words.check_again {
                view.primary = button("Check again", true);
            }
        }
    }
    view.focus = if view.primary.is_some() {
        FocusTarget::Primary
    } else {
        FocusTarget::Secondary
    };
    view
}

/// An install that is over: the usual words; one that ran while the app was closed says so and offers pacman's lines.
fn ended(view: &mut InstallView, over: &Over, label: &str, several: bool) {
    let listed = transaction_of(&over.action).len();
    match &over.outcome {
        Some(Outcome::Ok) => done_words(view, label, several, &over.notices, listed),
        Some(outcome) => install_failed(
            view,
            &JobFailure::Ended {
                end: JobEnd::Finished(outcome.clone()),
                notices: over.notices.clone(),
                step: over.step,
            },
            label,
            listed,
            // A job that ended while this app was closed met a lock that may be gone: what is there now is not its.
            LockAge::Absent,
        ),
        None => {
            view.kind = CardKind::Alert;
            unknown_result(view, label);
            for notice in &over.notices {
                add_line(view, &notice_line(notice, listed));
            }
        }
    }
    // Only to be acknowledged: this app has no review to go back to.
    view.secondary = None;
    let watched_success = !over.while_closed && over.outcome == Some(Outcome::Ok);
    view.primary = button(if watched_success { "Done" } else { "OK" }, true);
    if !over.while_closed {
        return;
    }
    let started = local_time(over.id.started_at);
    let finished = over.finished_at.map(local_time);
    let ran = ran_while_closed(&over.action, &started, finished.as_deref());
    if over.outcome == Some(Outcome::Ok) {
        // With the check skipped the title stays `done_words`'s, and nothing is counted as installed.
        let skipped = over.notices.contains(&Notice::RemovalCheckSkipped);
        let mut lines = if skipped {
            vec![ran, CHECK_SKIPPED_LINE.to_string()]
        } else {
            view.title_before = finished_title(&over.action, &started);
            vec![match &finished {
                Some(finished) if !view.attention => finished_body(&over.action, finished),
                _ => ran,
            }]
        };
        lines.extend(
            over.notices
                .iter()
                .filter(|notice| **notice != Notice::RemovalCheckSkipped)
                .map(|notice| notice_line(notice, listed)),
        );
        let names = transaction_of(&over.action);
        if needs_restart(names.iter().map(|item| item.name.as_str()))
            && !nothing_installed(&over.notices, listed)
        {
            let advice = if skipped {
                RESTART_UNCONFIRMED
            } else {
                RESTART_LINE
            };
            lines.push(advice.to_string());
        }
        view.body = lines.join("\n");
    } else {
        view.body = format!("{ran}\n{}", view.body);
    }
    view.panel.offer_details = true;
    view.panel.details_open = over.details_open;
    if over.details_open {
        view.panel.details = over.lines.join("\n");
    }
}

fn install_failed(
    view: &mut InstallView,
    failure: &JobFailure,
    label: &str,
    listed: usize,
    lock: LockAge,
) {
    view.kind = CardKind::Alert;
    view.current_pill = 2;
    view.title_before = format!("Tidewise couldn't install {label}");
    view.primary = button("Check again", true);
    view.secondary = button("Close", true);
    let lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    let (end, notices, step) = match failure {
        JobFailure::NotSent(error) => {
            view.body =
                "Tidewise made a request its helper would refuse. Nothing was changed.".to_string();
            view.technical = vec![format!("{error:?}")];
            view.report = REPORT.to_string();
            return;
        }
        JobFailure::Ended { end, notices, step } => (end, notices, *step),
    };
    match end {
        JobEnd::Finished(Outcome::Error(kind)) => {
            let words = failure_words(kind, notices, listed, Screen::Install, lock, step);
            match words.title {
                Title::Default => {}
                Title::Ended => {
                    view.title_before = format!("Installing {label} ended with an error");
                }
                Title::Own(title) => view.title_before = title,
            }
            view.body = words.body;
            view.technical = words.technical;
            view.commands = words.commands;
            if words.report {
                view.report = REPORT.to_string();
            }
            // The words already say what changed; the notice lines only add to them when something did. The one
            // about the journal is about something else and always passes on.
            if !words.notice_lines {
                for notice in notices
                    .iter()
                    .filter(|notice| matches!(notice, Notice::AuditEntryNotWritten))
                {
                    view.body.push('\n');
                    view.body.push_str(&notice_line(notice, listed));
                }
                return;
            }
        }
        JobEnd::NotAuthorised { stderr } => {
            view.body = NOT_AUTHORISED.to_string();
            view.technical = lines(stderr);
        }
        JobEnd::NoPolkitAgent { stderr } => {
            view.body = NO_POLKIT_AGENT.to_string();
            view.technical = lines(stderr);
        }
        JobEnd::HelperMissing => {
            view.body = "Tidewise's helper is not installed, so Tidewise can't install apps. \
                         Reinstall Tidewise. Nothing was changed."
                .to_string();
        }
        JobEnd::HelperRefusedToStart { stderr } => {
            view.body = "Tidewise's helper refused to start. Nothing was changed.".to_string();
            view.technical = lines(stderr);
        }
        JobEnd::CouldNotProtectJob { stderr } => {
            view.body = CANNOT_PROTECT_JOB.to_string();
            view.technical = lines(stderr);
        }
        JobEnd::CouldNotStart { reason } => {
            view.body =
                "Tidewise could not start the password window. Nothing was changed.".to_string();
            view.technical = lines(reason);
        }
        // Neither of the first two reaches this card (the model shows them elsewhere); if one did, nothing is claimed.
        JobEnd::Finished(Outcome::Ok) | JobEnd::PromptClosed => unknown_result(view, label),
        JobEnd::NoResult {
            exit,
            unreadable,
            stderr,
        } => {
            unknown_result(view, label);
            view.technical = vec![
                exit.map_or_else(
                    || "exit code: none (stopped by a signal)".to_string(),
                    |code| format!("exit code: {code}"),
                ),
                format!("unreadable lines from the helper: {unreadable}"),
            ];
            view.technical.extend(lines(stderr));
        }
    }
    for notice in notices {
        add_line(view, &notice_line(notice, listed));
    }
}

fn unknown_result(view: &mut InstallView, label: &str) {
    view.title_before = format!("The result of installing {label} is unknown");
    view.body = unknown_result_words("install");
    view.commands = vec![CHECK_LOCK_IN_USE.to_string()];
    view.after_commands = AFTER_UNKNOWN_RESULT.to_string();
}

/// A notice's line goes at the end of the card's words: after the command rows, if words follow them.
fn add_line(view: &mut InstallView, line: &str) {
    let words = if view.after_commands.is_empty() {
        &mut view.body
    } else {
        &mut view.after_commands
    };
    words.push('\n');
    words.push_str(line);
}

fn review_row(model: &InstallModel, item: &PlanItem) -> ReviewRow {
    let asked = model.request().targets.contains(&item.package);
    // A group's kept members are targets nobody named one by one; a provider counts only if the user was asked.
    let picked = match item.role {
        Role::Target => !asked,
        Role::Provider => was_picked(model, &item.package),
        // `Update` cannot reach the review yet: such a plan shows "needs updating first" (6.6 gives it a row).
        Role::Dependency | Role::Update => false,
    };
    let why = if asked {
        "You asked for this"
    } else if picked {
        "You picked this"
    } else {
        "Needed by what you're installing"
    };
    ReviewRow {
        name: item.package.name.clone(),
        version: item.version.clone(),
        why: why.to_string(),
        // `%s` is what is still to download: 0 for a file that is in the cache already.
        size: if item.download_size == 0 {
            "Already downloaded".to_string()
        } else {
            format_size(item.download_size)
        },
        bold: asked || picked,
    }
}

/// Was this package the answer to a provider question?
fn was_picked(model: &InstallModel, package: &PackageRef) -> bool {
    model
        .steps()
        .iter()
        .any(|step| match (&step.question, &step.draft) {
            (Question::ChooseProvider { candidates, .. }, Draft::Provider(index)) => candidates
                .get(*index)
                .is_some_and(|candidate| candidate.package == *package),
            _ => false,
        })
}

pub(crate) fn size_tile(label: &str, bytes: u64) -> TileView {
    let (number, unit) = split_size(&format_size(bytes));
    TileView {
        label: label.to_string(),
        number,
        unit,
        words: false,
    }
}

pub(crate) fn download_tile(bytes: u64) -> TileView {
    if bytes == 0 {
        TileView {
            label: "Download".to_string(),
            number: "Nothing to download".to_string(),
            words: true,
            ..TileView::default()
        }
    } else {
        size_tile("Download", bytes)
    }
}

/// New installed sizes less what the installed versions take now (pacman's "Net Upgrade Size").
fn disk_tile(items: &[PlanItem]) -> TileView {
    let new = items
        .iter()
        .fold(0u64, |sum, item| sum.saturating_add(item.installed_size));
    let now = items.iter().fold(0u64, |sum, item| {
        sum.saturating_add(item.current_size.unwrap_or(0))
    });
    let label = if new < now {
        "Disk space freed"
    } else {
        "Extra disk space"
    };
    size_tile(label, new.abs_diff(now))
}

/// pacman's own figures for one package.
pub(crate) fn technical_item(item: &PlanItem) -> String {
    let installed = if item.installed_size_text.is_empty() {
        "unknown"
    } else {
        &item.installed_size_text
    };
    format!(
        "{} {} · download {} bytes · Installed Size : {installed}",
        spec(&item.package),
        item.version,
        item.download_size
    )
}

/// A shared library (`libjack.so`, `libfoo.so.2`), by the name pacman asks about.
fn is_library(name: &str) -> bool {
    name.ends_with(".so") || name.contains(".so.")
}

/// A plain name every candidate provides that the library is called after: `jack` for `libjack.so`.
fn shared_name<'a>(library: &str, candidates: &'a [Candidate]) -> Option<&'a str> {
    let (first, rest) = candidates.split_first()?;
    first.provides.iter().map(String::as_str).find(|name| {
        !is_library(name)
            && library.contains(name)
            && rest
                .iter()
                .all(|other| other.provides.iter().any(|p| p == name))
    })
}

fn blocked(view: &mut InstallView, model: &InstallModel, blockers: &[Blocker]) {
    view.kind = CardKind::Alert;
    view.unchanged = UNCHANGED.to_string();
    view.secondary = button(back_label(model), true);
    view.technical = blockers.iter().map(technical_line).collect();
    if let Some(words) = blockers.first().and_then(stop_words) {
        // The words say that nothing changed.
        view.unchanged = String::new();
        view.title_before = words.title;
        view.body = words.body;
        view.technical = words.technical;
        return;
    }
    match blockers.first() {
        Some(Blocker::ReplacedBy { requested, by }) => {
            let names: Vec<String> = by.iter().map(|item| item.name.clone()).collect();
            let specs: Vec<String> = by.iter().map(spec).collect();
            view.title_before = format!(
                "{} is now provided by {}",
                requested.name,
                names_text(&names)
            );
            view.body = format!(
                "You picked {}, but pacman would install {} for it. \
                 Tidewise only installs what you see, so it stopped here.",
                spec(requested),
                names_text(&specs)
            );
            view.unchanged = String::new();
            if let ([_], [only]) = (blockers, by.as_slice()) {
                view.primary = button(&format!("Install {} instead", only.name), true);
            }
        }
        Some(Blocker::NothingProvides {
            dependency,
            required_by,
        }) => {
            view.title_before = format!(
                "Nothing in the repositories gives {required_by} the {dependency} it needs"
            );
            view.body = format!(
                "{required_by} needs {dependency}, and none of the packages in the repositories \
                 fits. This usually sorts itself out when the repositories update."
            );
            view.code_lines = vec![format!("needed:   {dependency}   (by {required_by})")];
        }
        Some(Blocker::NotFound(names)) => {
            view.title_before = format!("pacman doesn't know {}", names_text(names));
            view.body = unknown_body();
        }
        Some(Blocker::UnknownRepo(repo)) => {
            view.title_before = format!("pacman doesn't know the repository {repo}");
            view.body = unknown_body();
        }
        Some(Blocker::UnknownGroup(group)) => {
            view.title_before = format!("pacman doesn't know the group {group}");
            view.body = unknown_body();
        }
        Some(Blocker::MissingFromList { .. }) => {
            // The same words as any other "pacman's answers did not add up" stop.
            let text = error_text(
                &PacmanError::Inconsistent {
                    reason: "a requested package is missing from the list",
                },
                Doing::Resolving,
            );
            view.title_before = text.title;
            view.body = text.body;
            view.report = REPORT.to_string();
        }
        Some(Blocker::TwoVersionsNeeded { dependency }) => {
            view.title_before = format!(
                "These packages need two different versions of {dependency}; \
                 Tidewise can't install them together yet."
            );
        }
        // Handled above, with the words shared with the update screen.
        Some(
            Blocker::UnrecognisedOutput { .. }
            | Blocker::Downgrade { .. }
            | Blocker::DatabaseMoved { .. },
        ) => {}
        Some(Blocker::NothingToInstall) | None => {
            view.title_before = "Nothing to install".to_string();
            view.body = "Everything you chose stays as it is.".to_string();
        }
    }
}

fn unknown_body() -> String {
    "The package lists may have changed since you searched. \
     Search again to see what is there now."
        .to_string()
}

/// One line of the technical details for a blocker.
fn technical_line(blocker: &Blocker) -> String {
    match blocker {
        Blocker::NothingToInstall => "nothing to install".to_string(),
        Blocker::NotFound(names) => format!("not found: {}", names.join(", ")),
        Blocker::UnknownRepo(repo) => format!("unknown repository: {repo}"),
        Blocker::UnknownGroup(group) => format!("unknown group: {group}"),
        Blocker::NothingProvides {
            dependency,
            required_by,
        } => format!("{required_by} needs {dependency}: nothing provides it"),
        Blocker::ReplacedBy { requested, by } => format!(
            "{} is provided by {}",
            spec(requested),
            by.iter().map(spec).collect::<Vec<_>>().join(", ")
        ),
        Blocker::MissingFromList { requested } => {
            format!("missing from pacman's list: {}", spec(requested))
        }
        Blocker::TwoVersionsNeeded { dependency } => {
            format!("{dependency}: needed at two versions")
        }
        Blocker::UnrecognisedOutput { details } => details.clone(),
        Blocker::Downgrade {
            package,
            installed,
            new,
        } => format!("{package}: {installed} -> {new}"),
        Blocker::DatabaseMoved { path } => format!("DBPath = {path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure_words::refusal_text;
    use crate::install_model::{WorkAnswer, WorkStage};
    use tidewise_helper_protocol::ErrorKind;
    use tidewise_helper_protocol::Phase as Stage;
    use tidewise_helper_protocol::{Details, Downgrade, Event, Progress};
    use tidewise_pacman::{
        Blocker, Candidate, GroupChoice, InstallDecision, InstallPlan, PackageRef, PacmanError,
        PlanItem, Question, Resolution, Role,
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
                    version: "25.0-1".to_string(),
                    description: format!("{name} runtime"),
                    provides: Vec::new(),
                })
                .collect(),
            default,
        }
    }

    fn group(members: &[(&str, Option<&str>)]) -> Question {
        Question::ChooseGroupMembers {
            group: "plasma".to_string(),
            members: members
                .iter()
                .map(|(name, installed)| GroupChoice {
                    package: pkg(name),
                    version: "6.5-1".to_string(),
                    installed_version: installed.map(str::to_string),
                })
                .collect(),
        }
    }

    fn installed(name: &str, differs: bool) -> Question {
        Question::AlreadyInstalled {
            target: pkg(name),
            installed_version: "3.0.22-2".to_string(),
            repo_version: if differs { "3.0.21-9" } else { "3.0.22-2" }.to_string(),
            differs_without_update: differs,
        }
    }

    fn plan(items: usize) -> InstallPlan {
        InstallPlan {
            asked: true,
            decision: InstallDecision::Allowed { ignored: 0 },
            targets: vec![pkg("dbeaver")],
            providers: Vec::new(),
            items: (0..items)
                .map(|n| PlanItem {
                    package: pkg(&format!("p{n}")),
                    version: "1-1".to_string(),
                    role: Role::Dependency,
                    installed_version: None,
                    download_size: 1,
                    installed_size: 1,
                    installed_size_text: String::new(),
                    current_size: None,
                })
                .collect(),
            download_total: 0,
            installed_total: 0,
        }
    }

    fn answered(target: &str, answer: Resolution) -> InstallModel {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg(target)).unwrap();
        model.done(ticket.number, Ok(WorkAnswer::Resolved(answer)));
        model
    }

    fn asking(target: &str, questions: Vec<Question>) -> InstallModel {
        answered(target, Resolution::NeedsAnswers(questions))
    }

    fn blocked(target: &str, blockers: Vec<Blocker>) -> InstallModel {
        answered(target, Resolution::Blocked(blockers))
    }

    fn button(label: &str, enabled: bool) -> Option<ButtonView> {
        Some(ButtonView {
            label: label.to_string(),
            enabled,
        })
    }

    #[test]
    fn a_closed_model_shows_nothing() {
        let view = install_view(&InstallModel::new());
        assert!(!view.open);
        assert_eq!(view.kind, CardKind::Closed);
    }

    #[test]
    fn the_waiting_card_says_what_is_happening_and_can_be_cancelled() {
        let mut model = InstallModel::new();
        model.open(pkg("dbeaver"));
        let view = install_view(&model);
        assert!(view.open);
        assert_eq!(view.kind, CardKind::Working);
        assert_eq!(view.heading, "Install dbeaver");
        assert_eq!(view.crumb, "dbeaver");
        assert_eq!(view.current_pill, 0);
        assert_eq!(view.title_before, "Working out what dbeaver needs…");
        assert_eq!(
            view.body,
            "Asking pacman for a dry run. Nothing is installed yet."
        );
        assert_eq!(view.slow_note, "");
        assert_eq!(view.primary, None);
        assert_eq!(view.secondary, button("Cancel", true));
        model.mark_slow();
        assert_eq!(
            install_view(&model).slow_note,
            "This is taking longer than usual."
        );
    }

    #[test]
    fn the_stale_card_leads_to_the_update_screen() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(ticket.number, Ok(WorkAnswer::MustUpdate));
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Stale);
        assert_eq!(view.title_before, "Your system needs updating first");
        assert_eq!(
            view.body,
            "Arch only supports adding apps to an up-to-date system. \
             Installing dbeaver alone could break other apps."
        );
        assert_eq!(view.primary, button("Update system", true));
        assert_eq!(view.secondary, button("Back to details", true));
        assert_eq!(
            view.hint,
            "Tidewise can't update and install in one go yet. Update your system first, then \
             install dbeaver."
        );
    }

    #[test]
    fn one_provider_question_has_no_step_counter() {
        let model = asking(
            "dbeaver",
            vec![provider(
                "java-runtime",
                &["jre-openjdk", "jre21-openjdk"],
                0,
            )],
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Provider);
        assert_eq!(view.step_text, "");
        assert!(view.dots.is_empty());
        assert_eq!(view.title_before, "dbeaver needs ");
        assert_eq!(view.title_mono, "java-runtime");
        assert_eq!(view.title_after, "");
        assert_eq!(
            view.body,
            "Pick one. Any of them works; if you're not sure, keep pacman's default."
        );
        assert_eq!(view.group_label, "Pick a package for java-runtime");
        assert_eq!(
            view.options,
            [
                OptionView {
                    label: "jre-openjdk".to_string(),
                    meta: "25.0-1".to_string(),
                    detail: "jre-openjdk runtime".to_string(),
                    tag: "pacman's default".to_string(),
                    checked: true,
                    member: None,
                },
                OptionView {
                    label: "jre21-openjdk".to_string(),
                    meta: "25.0-1".to_string(),
                    detail: "jre21-openjdk runtime".to_string(),
                    tag: String::new(),
                    checked: false,
                    member: None,
                },
            ]
        );
        assert_eq!(view.primary, button("Continue with jre-openjdk", true));
        assert_eq!(view.secondary, button("Cancel", true));
    }

    #[test]
    fn the_default_tag_follows_pacmans_default_and_the_button_follows_the_pick() {
        let mut model = asking(
            "dbeaver",
            vec![provider("java-runtime", &["a-jre", "b-jre"], 1)],
        );
        let view = install_view(&model);
        assert_eq!(view.options[1].tag, "pacman's default");
        assert!(view.options[1].checked);
        model.choose(0);
        let view = install_view(&model);
        assert!(view.options[0].checked && !view.options[1].checked);
        assert_eq!(view.primary, button("Continue with a-jre", true));
    }

    #[test]
    fn several_questions_come_one_at_a_time() {
        let mut model = asking(
            "dbeaver",
            vec![
                provider("a", &["a1", "a2"], 0),
                provider("b", &["b1", "b2"], 0),
                provider("c", &["c1", "c2"], 0),
            ],
        );
        let view = install_view(&model);
        assert_eq!(view.step_text, "Question 1 of 3");
        assert_eq!(view.dots, [1, 2, 2]);
        assert_eq!(view.primary, button("Next question", true));
        assert_eq!(view.secondary, button("Cancel", true));
        model.go_on();
        let view = install_view(&model);
        assert_eq!(view.step_text, "Question 2 of 3");
        assert_eq!(view.dots, [0, 1, 2]);
        assert_eq!(view.secondary, button("Back", true));
        assert_eq!(view.group_label, "Question 2 of 3. Pick a package for b");
        model.go_on();
        let view = install_view(&model);
        assert_eq!(view.step_text, "Question 3 of 3");
        assert_eq!(view.primary, button("Continue with c1", true));
    }

    #[test]
    fn a_dependency_with_a_version_stays_in_the_mono_part() {
        let model = asking(
            "dbeaver",
            vec![provider("java-runtime>=21", &["a", "b"], 0)],
        );
        assert_eq!(install_view(&model).title_mono, "java-runtime>=21");
    }

    /// pacman's question about a shared library, as the resolver hands it over.
    fn library(provides: &[&[&str]]) -> Question {
        let names = ["jack2", "pipewire-jack"];
        Question::ChooseProvider {
            dependency: "libjack.so=0-64".to_string(),
            name: "libjack.so".to_string(),
            needed_by: Some("firefox".to_string()),
            candidates: names
                .iter()
                .zip(provides)
                .map(|(name, provides)| Candidate {
                    package: pkg(name),
                    version: "1-1".to_string(),
                    description: format!("{name} description"),
                    provides: provides.iter().map(|p| p.to_string()).collect(),
                })
                .collect(),
            default: 0,
        }
    }

    /// The human's words, WBS 6.20b: what it is for first; the library's own name only under Technical details.
    #[test]
    fn a_library_question_leads_with_what_it_is_for() {
        let view = install_view(&asking(
            "carla",
            vec![library(&[
                &["jack", "libjack.so"],
                &["jack", "libjack.so", "pipewire"],
            ])],
        ));
        assert_eq!(view.title_before, "firefox needs a library: jack");
        assert_eq!(
            view.body,
            "Pick one. Any of them works; if you're not sure, keep pacman's default."
        );
        assert_eq!(
            (view.title_mono.as_str(), view.title_after.as_str()),
            ("", "")
        );
        assert_eq!(view.group_label, "Pick a package for the library");
        assert_eq!(view.technical, ["pacman asks about: libjack.so=0-64"]);
        let details: Vec<&str> = view.options.iter().map(|o| o.detail.as_str()).collect();
        assert_eq!(details, ["jack2 description", "pipewire-jack description"]);
        assert!(!format!("{}{}", view.title_before, view.group_label).contains(".so"));
    }

    #[test]
    fn a_library_with_no_shared_plain_name_is_just_a_library() {
        let view = install_view(&asking(
            "carla",
            vec![library(&[&["libjack.so"], &["libjack.so"]])],
        ));
        assert_eq!(
            view.title_before,
            "firefox needs a library that several packages offer"
        );
    }

    #[test]
    fn another_pick_than_pacmans_default_is_not_followed_by_next_question() {
        let mut model = asking(
            "dbeaver",
            vec![
                provider("a", &["a1", "a2"], 0),
                provider("b", &["b1", "b2"], 0),
            ],
        );
        assert_eq!(install_view(&model).primary, button("Next question", true));
        model.choose(1);
        assert_eq!(
            install_view(&model).primary,
            button("Continue with a2", true)
        );
    }

    #[test]
    fn a_check_that_stopped_before_the_password_says_why() {
        let view = install_view(&blocked(
            "firefox",
            vec![Blocker::Downgrade {
                package: "mesa".to_string(),
                installed: "2-1".to_string(),
                new: "1-1".to_string(),
            }],
        ));
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(
            view.title_before,
            "This would install an older version of mesa"
        );
        assert_eq!(view.primary, None);
        assert_eq!(view.technical, ["mesa: 2-1 -> 1-1"]);
        assert_eq!(view.unchanged, "");
    }

    #[test]
    fn a_review_pacman_was_not_asked_about_says_so() {
        let mut plan = plan(1);
        plan.asked = false;
        let view = install_view(&answered("dbeaver", Resolution::Ready(plan)));
        assert_eq!(view.kind, CardKind::Review);
        assert_eq!(view.lists_note, NOT_ASKED);
    }

    #[test]
    fn the_group_card_sets_installed_members_apart() {
        let model = asking(
            "plasma",
            vec![group(&[
                ("plasma-desktop", None),
                ("kwin", Some("6.5-1")),
                ("kscreen", None),
            ])],
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Members);
        assert_eq!(view.title_before, "plasma is a group of packages");
        assert_eq!(
            view.body,
            "Choose the members to install. All you don't have yet start selected; members you already have stay as \
             they are."
        );
        assert_eq!(view.selection_text, "2 of 2 selected · 1 already installed");
        assert!(view.show_select_buttons);
        let names: Vec<&str> = view.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(names, ["plasma-desktop", "kscreen"]);
        assert!(view.options.iter().all(|o| o.checked));
        assert_eq!(
            view.installed_heading,
            "Already installed, not installed again"
        );
        assert_eq!(
            view.installed_rows,
            [InstalledRow {
                name: "kwin".to_string(),
                version: "6.5-1".to_string()
            }]
        );
        assert_eq!(view.primary, button("Continue with 2 packages", true));
    }

    #[test]
    fn a_member_row_knows_its_place_among_all_members_so_the_right_box_is_ticked() {
        let mut model = asking(
            "plasma",
            vec![group(&[
                ("kwin", Some("6.5-1")),
                ("kate", Some("6.5-1")),
                ("plasma-desktop", None),
                ("kscreen", None),
            ])],
        );
        let view = install_view(&model);
        let members: Vec<Option<usize>> = view.options.iter().map(|o| o.member).collect();
        // two rows, for members 2 and 3 (0 and 1 are installed and have no row)
        assert_eq!(members, [Some(2), Some(3)]);
        // the window toggles by that number: row 1 (kscreen) goes off, row 0 stays on
        model.toggle(view.options[1].member.unwrap());
        let view = install_view(&model);
        assert!(view.options[0].checked);
        assert!(!view.options[1].checked);
    }

    #[test]
    fn unticking_members_changes_the_count_and_zero_turns_the_button_off() {
        let mut model = asking("plasma", vec![group(&[("a", None), ("b", None)])]);
        assert_eq!(
            install_view(&model).body,
            "Choose the members to install. All of them start selected."
        );
        model.toggle(0);
        let view = install_view(&model);
        assert_eq!(view.selection_text, "1 of 2 selected");
        assert_eq!(view.primary, button("Continue with 1 package", true));
        assert!(!view.options[0].checked && view.options[1].checked);
        model.select_none();
        let view = install_view(&model);
        assert_eq!(view.selection_text, "0 of 2 selected");
        assert_eq!(view.primary, button("Continue with 0 packages", false));
        // VM 3.7 (WBS 6.29): the words above the list stay true with nothing ticked.
        assert_eq!(
            view.body,
            "Choose the members to install. All of them start selected."
        );
    }

    #[test]
    fn while_the_lists_are_fetched_the_card_says_so() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.stage(ticket.number, WorkStage::GettingLists);
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Working);
        assert_eq!(view.title_before, "Working out what dbeaver needs…");
        assert_eq!(
            view.body,
            "Getting the latest package lists, to check whether your system needs updating first. After a restart this \
             can take up to a minute. Nothing is installed yet."
        );
        assert_eq!(view.slow_note, "");
        model.stage(ticket.number, WorkStage::DryRun);
        assert_eq!(
            install_view(&model).body,
            "Asking pacman for a dry run. Nothing is installed yet."
        );
    }

    /// VM 2.3 (WBS 6.29): the card of a killed helper's install is the install screen's, not "Update system".
    #[test]
    fn a_reopened_install_that_stopped_reporting_is_on_the_install_screen() {
        use crate::reattach::{Busy, Reattached};
        use tidewise_helper_protocol::{Action, Install};
        let action = Action::Install(Install {
            targets: vec![tidewise_helper_protocol::PackageRef {
                repo: "extra".to_string(),
                name: "rust".to_string(),
            }],
            providers: Vec::new(),
            transaction: Vec::new(),
        });
        let mut model = InstallModel::new();
        assert!(model.show_reattached(Reattached::Busy {
            why: Busy::StoppedReporting,
            watched: None,
            action: Some(Box::new(action)),
        }));
        let view = install_view(&model);
        assert!(view.open);
        assert_eq!(view.heading, "Install rust");
        assert_eq!(view.crumb, "rust");
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(view.title_before, "Tidewise's job stopped reporting");
        assert_eq!(
            view.body,
            crate::reattach_view::busy_words(Busy::StoppedReporting).body
        );
        assert_eq!(view.primary, button("Check again", true));
        assert_eq!(view.secondary, None);
        assert_eq!(view.focus, FocusTarget::Primary);
    }

    #[test]
    fn a_group_with_every_member_installed_says_so_and_has_only_back() {
        let model = asking(
            "plasma",
            vec![group(&[("kwin", Some("6.5-1")), ("kate", Some("6.5-1"))])],
        );
        let view = install_view(&model);
        assert_eq!(
            view.body,
            "Every member of plasma is already installed, so there is nothing to add."
        );
        assert!(!view.show_select_buttons);
        assert!(view.options.is_empty());
        assert_eq!(view.installed_rows.len(), 2);
        assert_eq!(view.primary, None);
        assert_eq!(view.secondary, button("Cancel", true));
    }

    #[test]
    fn the_same_version_question_offers_leave_and_reinstall() {
        let mut model = asking("zsh", vec![installed("zsh", false)]);
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Choice);
        assert_eq!(view.title_before, "zsh is already installed");
        assert_eq!(
            view.body,
            "You have 3.0.22-2, the same version the repository has. There's usually nothing to do."
        );
        assert_eq!(view.group_label, "What to do with zsh");
        assert_eq!(view.options[0].label, "Leave it as it is");
        assert_eq!(
            view.options[0].detail,
            "Recommended. zsh is not in the list."
        );
        assert!(view.options[0].checked);
        assert_eq!(view.options[1].label, "Reinstall it");
        assert_eq!(
            view.options[1].detail,
            "Writes the same version's files again. Useful if they were damaged."
        );
        assert_eq!(view.primary, button("Continue", true));
        model.choose(1);
        assert!(install_view(&model).options[1].checked);
    }

    #[test]
    fn a_different_version_is_left_out_in_neutral_words() {
        let model = asking(
            "dbeaver",
            vec![installed("vlc", true), provider("x", &["x1", "x2"], 0)],
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Differs);
        assert_eq!(
            view.title_before,
            "Your vlc is a different version from the repository's"
        );
        assert_eq!(
            view.body,
            "You have 3.0.22-2; the repository has 3.0.21-9. Installing it would replace \
             yours, so Tidewise leaves vlc out."
        );
        assert_eq!(
            view.code_lines,
            [
                "installed  vlc 3.0.22-2".to_string(),
                "extra      vlc 3.0.21-9".to_string()
            ]
        );
        assert_eq!(view.primary, button("Continue without vlc", true));
    }

    #[test]
    fn the_only_package_of_another_version_has_only_back() {
        let model = asking("vlc", vec![installed("vlc", true)]);
        let view = install_view(&model);
        assert_eq!(view.primary, None);
        assert_eq!(view.secondary, button("Cancel", true));
    }

    #[test]
    fn a_renamed_package_offers_the_replacement() {
        let model = blocked(
            "cron",
            vec![Blocker::ReplacedBy {
                requested: pkg("cron"),
                by: vec![pkg("cronie")],
            }],
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(view.title_before, "cron is now provided by cronie");
        assert_eq!(
            view.body,
            "You picked extra/cron, but pacman would install extra/cronie for it. \
             Tidewise only installs what you see, so it stopped here."
        );
        assert_eq!(view.primary, button("Install cronie instead", true));
        assert_eq!(view.secondary, button("Back to details", true));
        assert_eq!(view.unchanged, "");
    }

    #[test]
    fn several_replacements_are_listed_and_none_is_offered() {
        let model = blocked(
            "cron",
            vec![Blocker::ReplacedBy {
                requested: pkg("cron"),
                by: vec![pkg("cronie"), pkg("fcron")],
            }],
        );
        let view = install_view(&model);
        assert_eq!(
            view.title_before,
            "cron is now provided by cronie and fcron"
        );
        assert_eq!(view.primary, None);
    }

    #[test]
    fn no_provider_that_fits_is_a_dead_end_with_what_was_needed() {
        let model = blocked(
            "dbeaver",
            vec![Blocker::NothingProvides {
                dependency: "java-runtime>=21".to_string(),
                required_by: "dbeaver".to_string(),
            }],
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(
            view.title_before,
            "Nothing in the repositories gives dbeaver the java-runtime>=21 it needs"
        );
        assert_eq!(
            view.body,
            "dbeaver needs java-runtime>=21, and none of the packages in the repositories fits. \
             This usually sorts itself out when the repositories update."
        );
        assert_eq!(
            view.code_lines,
            ["needed:   java-runtime>=21   (by dbeaver)"]
        );
        assert_eq!(view.primary, None);
        assert_eq!(
            view.unchanged,
            "Nothing was installed and nothing on your system changed."
        );
    }

    #[test]
    fn names_pacman_does_not_know_say_the_lists_changed() {
        let model = blocked(
            "dbeaver",
            vec![Blocker::NotFound(vec!["dbeaver".to_string()])],
        );
        let view = install_view(&model);
        assert_eq!(view.title_before, "pacman doesn't know dbeaver");
        assert_eq!(
            view.body,
            "The package lists may have changed since you searched. \
             Search again to see what is there now."
        );
        assert_eq!(view.technical, ["not found: dbeaver"]);
    }

    #[test]
    fn two_versions_of_one_name_say_so_and_offer_no_way_on() {
        let model = blocked(
            "need8",
            vec![Blocker::TwoVersionsNeeded {
                dependency: "jv".to_string(),
            }],
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(
            view.title_before,
            "These packages need two different versions of jv; Tidewise can't install them together yet."
        );
        assert_eq!(view.body, "");
        assert_eq!(view.primary, None);
        assert_eq!(view.technical, ["jv: needed at two versions"]);
        assert_eq!(
            view.unchanged,
            "Nothing was installed and nothing on your system changed."
        );
    }

    #[test]
    fn nothing_to_install_after_leaving_everything_out() {
        let model = blocked("zsh", vec![Blocker::NothingToInstall]);
        let view = install_view(&model);
        assert_eq!(view.title_before, "Nothing to install");
        assert_eq!(view.body, "Everything you chose stays as it is.");
    }

    #[test]
    fn a_target_missing_from_pacmans_list_is_a_bug_card() {
        let model = blocked(
            "dbeaver",
            vec![Blocker::MissingFromList {
                requested: pkg("dbeaver"),
            }],
        );
        let view = install_view(&model);
        assert_eq!(
            view.title_before,
            "Tidewise couldn't work out what to install"
        );
        assert_eq!(
            view.body,
            "pacman's answers didn't add up, so Tidewise did not go on. \
             This is a bug in Tidewise, not something you did."
        );
        assert_eq!(
            view.report,
            "Report problems at github.com/Cyber-Programmer/tidewise/issues"
        );
        assert_eq!(
            view.technical,
            ["missing from pacman's list: extra/dbeaver"]
        );
    }

    #[test]
    fn a_failed_resolve_offers_try_again_unless_it_is_a_bug() {
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(
            ticket.number,
            Err(PacmanError::Failed {
                code: Some(1),
                stderr: "error: unable to lock database".to_string(),
            }),
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(
            view.title_before,
            "pacman couldn't work out what to install"
        );
        assert_eq!(view.primary, button("Try again", true));
        assert_eq!(
            view.technical,
            ["exit code 1: error: unable to lock database"]
        );
        let ticket = model.try_again().unwrap();
        model.done(ticket.number, Err(PacmanError::TooManyRounds { limit: 5 }));
        let view = install_view(&model);
        assert_eq!(view.title_before, "This install needs too many questions");
        assert_eq!(view.primary, None);
    }

    // ---- the review (WBS 6.3) ----------------------------------------------------------------------------

    /// A package of a plan: `download` is pacman's `%s`, `current` what the installed version takes now.
    fn item(name: &str, role: Role, download: u64, size: u64, current: Option<u64>) -> PlanItem {
        PlanItem {
            package: pkg(name),
            version: "1.0-1".to_string(),
            role,
            installed_version: current.map(|_| "1.0-1".to_string()),
            download_size: download,
            installed_size: size,
            installed_size_text: format!("{name} KiB"),
            current_size: current,
        }
    }

    fn plan_of(items: Vec<PlanItem>) -> InstallPlan {
        InstallPlan {
            asked: true,
            decision: InstallDecision::Allowed { ignored: 0 },
            targets: vec![pkg("dbeaver")],
            providers: Vec::new(),
            download_total: items.iter().map(|i| i.download_size).sum(),
            installed_total: items.iter().map(|i| i.installed_size).sum(),
            items,
        }
    }

    fn reviewing(items: Vec<PlanItem>) -> InstallView {
        install_view(&answered("dbeaver", Resolution::Ready(plan_of(items))))
    }

    fn tile(label: &str, number: &str, unit: &str) -> TileView {
        TileView {
            label: label.to_string(),
            number: number.to_string(),
            unit: unit.to_string(),
            words: false,
        }
    }

    fn row(name: &str, why: &str, size: &str, bold: bool) -> ReviewRow {
        ReviewRow {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            why: why.to_string(),
            size: size.to_string(),
            bold,
        }
    }

    /// A dbeaver install after one provider question, where `jre21-openjdk` was picked.
    fn picked_a_provider() -> InstallModel {
        let mut model = asking(
            "dbeaver",
            vec![provider(
                "java-runtime",
                &["jre-openjdk", "jre21-openjdk"],
                0,
            )],
        );
        model.choose(1);
        let ticket = model.go_on().expect("the last question starts a resolve");
        let plan = plan_of(vec![
            item("java-common", Role::Provider, 2_000, 4_000, None),
            item("jre21-openjdk", Role::Provider, 3_000_000, 5_000_000, None),
            item("nss", Role::Dependency, 0, 1_000_000, None),
            item("dbeaver", Role::Target, 100_000_000, 128_400_000, None),
        ]);
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::Ready(plan))),
        );
        model
    }

    // ---- running the install (WBS 6.4b) -------------------------------------------------------------------

    /// dbeaver reviewed, then Install pressed.
    fn installing() -> (InstallModel, u64) {
        let mut model = answered(
            "dbeaver",
            Resolution::Ready(plan_of(vec![item("dbeaver", Role::Target, 10, 20, None)])),
        );
        let ticket = model.start_install().expect("a job");
        (model, ticket.number)
    }

    fn ended(end: JobEnd) -> InstallView {
        let (mut model, number) = installing();
        model.job_ended(number, end);
        install_view(&model)
    }

    #[test]
    fn the_review_warns_before_the_password_and_the_running_card_can_show_details() {
        let view = reviewing(vec![item("dbeaver", Role::Target, 10, 20, None)]);
        assert_eq!(view.confirm_note, crate::job_view::CONFIRM_NOTE);

        let (mut model, number) = installing();
        assert_eq!(install_view(&model).confirm_note, "");
        assert!(!model.job_heard());
        let line = tidewise_helper_protocol::OutputLine::from_raw("checking keyring...");
        model.job_event(number, Event::Output(line));
        assert!(model.job_heard());
        model.toggle_details();
        let view = install_view(&model);
        assert!(view.panel.details_open);
        assert_eq!(view.panel.details, "checking keyring...");
        model.job_tick(7);
        assert_eq!(install_view(&model).panel.status, "Last activity now");
        model.job_tick(12);
        assert_eq!(install_view(&model).panel.status, "Last activity 5 s ago");
    }

    fn states(view: &InstallView) -> Vec<StageState> {
        view.stages.iter().map(|stage| stage.state).collect()
    }

    #[test]
    fn while_the_password_window_may_be_open_the_card_says_so() {
        let view = install_view(&installing().0);
        assert_eq!(view.kind, CardKind::Progress);
        assert_eq!(view.heading, "Installing dbeaver");
        assert_eq!(view.current_pill, 2);
        assert_eq!(view.title_before, "Waiting for your password");
        assert_eq!(
            view.body,
            "Your desktop asks for it. Tidewise never sees your password."
        );
        assert_eq!(view.percent_text, "");
        assert_eq!(view.hint, "");
        assert_eq!(
            view.stages
                .iter()
                .map(|stage| stage.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Checking the list again",
                "Downloading",
                "Checking downloads are genuine",
                "Installing",
                "Finishing (pacman hooks)"
            ]
        );
        assert_eq!(states(&view), [StageState::Later; 5]);
        assert_eq!((view.primary, view.secondary), (None, None));
    }

    #[test]
    fn each_phase_names_itself_with_its_count_and_marks_the_stages() {
        use StageState::{Done, Later, Now};
        let (mut model, number) = installing();
        let mut at = |phase, current, total| {
            model.job_event(
                number,
                Event::Progress(Progress {
                    phase,
                    current,
                    total,
                }),
            );
            let view = install_view(&model);
            assert!(view.panel.keep_on);
            assert_eq!(view.hint, "Installing can't be stopped halfway.");
            assert_eq!(view.body, "");
            assert_eq!((view.primary.clone(), view.secondary.clone()), (None, None));
            assert_eq!(view.indeterminate, view.percent_text.is_empty());
            (
                view.title_before.clone(),
                view.percent_text.clone(),
                states(&view),
            )
        };
        let words = |text: &str| text.to_string();
        assert_eq!(
            at(Stage::Checking, 0, 2),
            (
                words("Checking the list again"),
                words(""),
                vec![Now, Later, Later, Later, Later]
            )
        );
        assert_eq!(
            at(Stage::Downloading, 0, 2),
            (
                words("Downloading packages"),
                words(""),
                vec![Done, Now, Later, Later, Later]
            )
        );
        assert_eq!(
            at(Stage::Downloading, 1, 2),
            (
                words("Downloading packages"),
                words(""),
                vec![Done, Now, Later, Later, Later]
            )
        );
        // A cached package is not downloaded: the stage is simply passed.
        assert_eq!(
            at(Stage::Installing, 0, 2),
            (
                words("Installing packages"),
                words(""),
                vec![Done, Done, Done, Now, Later]
            )
        );
        assert_eq!(
            at(Stage::Installing, 2, 2),
            (
                words("Installing 2 of 2"),
                words("50 %"),
                vec![Done, Done, Done, Now, Later]
            )
        );
        assert_eq!(
            at(Stage::Hooks, 0, 2),
            (
                words("Finishing (pacman hooks)"),
                words(""),
                vec![Done, Done, Done, Done, Now]
            )
        );
    }

    #[test]
    fn the_done_card_says_it_is_ready_without_promising_a_launcher() {
        let view = ended(JobEnd::Finished(Outcome::Ok));
        assert_eq!(view.kind, CardKind::Done);
        assert_eq!(view.heading, "Installed");
        assert_eq!(view.title_before, "dbeaver is installed");
        assert_eq!(view.body, "dbeaver is installed and ready to use.");
        assert_eq!(view.primary, button("Show in Apps", true));
        assert_eq!(view.secondary, button("Done", true));
        assert_eq!(view.unchanged, "");
    }

    #[test]
    fn notices_change_the_heading_and_each_is_a_line() {
        let three =
            ["dbeaver", "lib-a", "lib-b"].map(|name| item(name, Role::Target, 10, 20, None));
        let mut model = answered("dbeaver", Resolution::Ready(plan_of(three.to_vec())));
        let number = model.start_install().expect("a job").number;
        model.job_event(number, Event::Notice(Notice::PackagesNotInstalled(2)));
        model.job_event(number, Event::Notice(Notice::AuditEntryNotWritten));
        model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        let view = install_view(&model);
        assert_eq!(view.title_before, "The install finished");
        assert_eq!(
            view.body,
            "2 packages from your list were not installed.\n\
             The helper could not write its entry in the system journal. \
             The package manager's own log still records every change."
        );
    }

    #[test]
    fn a_skipped_after_check_is_the_amber_note_on_the_done_card() {
        let one = vec![item("dbeaver", Role::Target, 10, 20, None)];
        let mut model = answered("dbeaver", Resolution::Ready(plan_of(one)));
        let number = model.start_install().expect("a job").number;
        model.job_event(number, Event::Notice(Notice::RemovalCheckSkipped));
        model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        let view = install_view(&model);
        assert_eq!(view.check_note, crate::job_view::CHECK_SKIPPED);
        assert_eq!(view.heading, "Install finished");
        assert_eq!(view.title_before, "pacman finished");
        assert_eq!(view.body, "pacman reported success.");
    }

    #[test]
    fn a_skipped_after_check_keeps_the_other_notices_under_the_same_title() {
        let one = vec![item("dbeaver", Role::Target, 10, 20, None)];
        let mut model = answered("dbeaver", Resolution::Ready(plan_of(one)));
        let number = model.start_install().expect("a job").number;
        model.job_event(number, Event::Notice(Notice::RemovalCheckSkipped));
        model.job_event(number, Event::Notice(Notice::AuditEntryNotWritten));
        model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        let view = install_view(&model);
        assert_eq!(view.title_before, "pacman finished");
        assert_eq!(
            view.body,
            "pacman reported success.\n\
             The helper could not write its entry in the system journal. \
             The package manager's own log still records every change."
        );
        assert_eq!(view.check_note, crate::job_view::CHECK_SKIPPED);
    }

    #[test]
    fn a_group_has_no_package_to_show_in_apps() {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        let mut plan = plan_of(vec![item("dbeaver", Role::Target, 10, 20, None)]);
        plan.targets = vec![pkg("dbeaver")];
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::Ready(plan))),
        );
        let job = model.start_install().expect("a job");
        model.job_ended(job.number, JobEnd::Finished(Outcome::Ok));
        let view = install_view(&model);
        assert_eq!(view.title_before, "plasma is installed");
        assert_eq!(view.primary, None);
        assert_eq!(view.focus, FocusTarget::Secondary);
    }

    #[test]
    fn a_closed_password_window_is_said_under_the_review() {
        let (mut model, number) = installing();
        model.job_ended(number, JobEnd::PromptClosed);
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Review);
        assert_eq!(
            view.primary_note,
            "The password prompt was closed. Nothing was changed."
        );
        assert_eq!(view.primary, button("Install 1 package", true));
    }

    fn failure(view: &InstallView) -> (&str, &str, Vec<&str>) {
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(view.current_pill, 2);
        assert_eq!(view.primary, button("Check again", true));
        assert_eq!(view.secondary, button("Close", true));
        assert_eq!(view.unchanged, "");
        (
            view.title_before.as_str(),
            view.body.as_str(),
            view.technical.iter().map(String::as_str).collect(),
        )
    }

    #[test]
    fn the_helpers_error_is_its_own_fixed_text_and_pacmans_words_stay_technical() {
        // (`VersionMismatch` has words of its own since 6.7a: see the test of the measured failures.)
        for kind in [ErrorKind::TransactionChanged, ErrorKind::DatabaseLocked] {
            let view = ended(JobEnd::Finished(Outcome::Error(kind.clone())));
            assert_eq!(
                failure(&view),
                (
                    "Tidewise couldn't install dbeaver",
                    refusal_text(&kind),
                    Vec::new()
                )
            );
        }
        // pacman may have stopped halfway, or after installing: the card claims neither.
        let kind = ErrorKind::PacmanFailed(Details::from_raw("error: one\nerror: two"));
        let view = ended(JobEnd::Finished(Outcome::Error(kind.clone())));
        assert_eq!(
            failure(&view),
            (
                "Installing dbeaver ended with an error",
                "The package manager stopped with an error. The technical details show what it said.\n\
                 Check Apps to see what is installed.",
                vec!["error: one", "error: two"]
            )
        );
    }

    #[test]
    fn the_card_that_says_go_back_has_a_back_button() {
        let view = ended(JobEnd::Finished(Outcome::Error(
            ErrorKind::ProviderNotChosen,
        )));
        assert!(view.body.contains("Go back and choose again."));
        assert_eq!(view.primary, button("Check again", true));
        assert_eq!(view.secondary, button("Back", true));
    }

    #[test]
    fn a_failure_still_says_what_the_helper_noticed() {
        let (mut model, number) = installing();
        model.job_event(number, Event::Notice(Notice::PackagesRemoved(1)));
        let kind = ErrorKind::DatabaseLocked;
        model.job_ended(number, JobEnd::Finished(Outcome::Error(kind.clone())));
        assert_eq!(
            install_view(&model).body,
            format!("{}\n1 package was removed.", refusal_text(&kind))
        );
    }

    #[test]
    fn a_package_notice_takes_away_the_installed_heading_and_the_check_mark() {
        for notice in [Notice::PackagesNotInstalled(1), Notice::PackagesRemoved(2)] {
            let (mut model, number) = installing();
            model.job_event(number, Event::Notice(notice));
            model.job_ended(number, JobEnd::Finished(Outcome::Ok));
            let view = install_view(&model);
            assert_eq!(view.heading, "Install finished", "{notice:?}");
            assert!(view.attention, "{notice:?}");
        }
        // A missing journal entry says nothing about the packages.
        let (mut model, number) = installing();
        model.job_event(number, Event::Notice(Notice::AuditEntryNotWritten));
        model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        let view = install_view(&model);
        assert_eq!(view.heading, "Installed");
        assert!(!view.attention);
    }

    #[test]
    fn the_ends_without_a_result_have_their_own_words() {
        // WBS 6.7b, board M4ErrorStates: one card for every 127 but "no agent" (decision 0016).
        let end = JobEnd::NotAuthorised {
            stderr: "Error executing command as another user: Not authorized\n".to_string(),
        };
        assert_eq!(
            failure(&ended(end)),
            (
                "Tidewise couldn't install dbeaver",
                "Tidewise didn't get permission to make this change. Nothing was changed. This happens when the \
                 password window is closed or the password is wrong. On a standard Arch setup, 3 such tries in a row \
                 (closing the window counts) lock the account that password belongs to for about 10 minutes, and its \
                 screen lock refuses that password too. If that happened, wait about 10 minutes, then try again.\nSee the \
                 troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
                 (github.com/Cyber-Programmer/tidewise).",
                vec!["Error executing command as another user: Not authorized"]
            )
        );
        let end = JobEnd::NoPolkitAgent {
            stderr: "Error executing command as another user: No authentication agent found.\n"
                .to_string(),
        };
        assert_eq!(
            failure(&ended(end)),
            (
                "Tidewise couldn't install dbeaver",
                "Tidewise couldn't ask for your password, because nothing in this desktop session can show the \
                 password window. Nothing was changed. Log out and back in, then try again. If it happens again, your \
                 desktop needs a polkit authentication agent.\nSee the troubleshooting guide: \
                 /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
                 (github.com/Cyber-Programmer/tidewise).",
                vec!["Error executing command as another user: No authentication agent found."]
            )
        );
        assert_eq!(
            failure(&ended(JobEnd::HelperMissing)),
            (
                "Tidewise couldn't install dbeaver",
                "Tidewise's helper is not installed, so Tidewise can't install apps. Reinstall Tidewise. \
                 Nothing was changed.",
                Vec::new()
            )
        );
        let end = JobEnd::HelperRefusedToStart {
            stderr: "cannot reset the limits".to_string(),
        };
        assert_eq!(
            failure(&ended(end)),
            (
                "Tidewise couldn't install dbeaver",
                "Tidewise's helper refused to start. Nothing was changed.",
                vec!["cannot reset the limits"]
            )
        );
        let end = JobEnd::CouldNotProtectJob {
            stderr: "tidewise-helper: could not protect this job from a logout or restart, so it did not start. Nothing \
                     was changed.\n"
                .to_string(),
        };
        assert_eq!(
            failure(&ended(end)),
            (
                "Tidewise couldn't install dbeaver",
                "Tidewise couldn't keep this job safe from a logout or restart, so it didn't start it. Nothing was \
                 changed. Tidewise needs systemd running the computer, as Arch Linux has by default. Restart the \
                 computer, then try again. If it happens again, report it.\nSee the troubleshooting guide: \
                 /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
                 (github.com/Cyber-Programmer/tidewise).",
                vec![
                    "tidewise-helper: could not protect this job from a logout or restart, so it did not start. \
                     Nothing was changed."
                ]
            )
        );
        let end = JobEnd::CouldNotStart {
            reason: "No such file or directory (os error 2)".to_string(),
        };
        assert_eq!(
            failure(&ended(end)),
            (
                "Tidewise couldn't install dbeaver",
                "Tidewise could not start the password window. Nothing was changed.",
                vec!["No such file or directory (os error 2)"]
            )
        );
    }

    /// WBS 6.7b (board M4ErrorStates; review 6.18 R-01): pacman may outlive the helper, so no restart yet, and the
    /// command to look with is a Copy row between the words.
    #[test]
    fn with_no_result_nothing_is_claimed() {
        let mut model = answered(
            "dbeaver",
            Resolution::Ready(plan_of(vec![item("dbeaver", Role::Target, 1, 1, None)])),
        );
        let number = model.start_install().unwrap().number;
        model.job_event(number, Event::Notice(Notice::AuditEntryNotWritten));
        model.job_ended(
            number,
            JobEnd::NoResult {
                exit: Some(1),
                unreadable: 2,
                stderr: "boom".to_string(),
            },
        );
        let view = install_view(&model);
        assert_eq!(
            view.title_before,
            "The result of installing dbeaver is unknown"
        );
        assert_eq!(
            view.body,
            "Tidewise couldn't tell whether the install finished. Don't restart your computer yet: pacman may still be \
             finishing, and stopping it halfway can leave a package half-written. Wait a few minutes. pacman has \
             finished when this says the file does not exist:"
        );
        assert_eq!(view.commands, ["sudo fuser /var/lib/pacman/db.lck"]);
        assert_eq!(
            view.after_commands,
            format!(
                "If it prints numbers, wait longer. If it prints nothing, pacman was stopped before it finished: \
                 don't restart yet, and see the troubleshooting guide.\nCheck Apps to see what is installed.\nSee \
                 the troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub \
                 page (github.com/Cyber-Programmer/tidewise).\n{}",
                notice_line(&Notice::AuditEntryNotWritten, 1)
            )
        );
        assert_eq!(
            view.technical,
            [
                "exit code: 1",
                "unreadable lines from the helper: 2",
                "boom"
            ]
        );
        let end = JobEnd::NoResult {
            exit: None,
            unreadable: 0,
            stderr: String::new(),
        };
        assert_eq!(
            failure(&ended(end)).2,
            [
                "exit code: none (stopped by a signal)",
                "unreadable lines from the helper: 0"
            ]
        );
    }

    #[test]
    fn a_request_the_helper_would_refuse_is_called_a_bug() {
        // The target is not in the list, which `validate` refuses.
        let mut model = answered(
            "dbeaver",
            Resolution::Ready(plan_of(vec![item("other", Role::Target, 1, 1, None)])),
        );
        assert_eq!(model.start_install(), None);
        let view = install_view(&model);
        assert_eq!(
            failure(&view).1,
            "Tidewise made a request its helper would refuse. Nothing was changed."
        );
        assert_eq!(
            view.report,
            "Report problems at github.com/Cyber-Programmer/tidewise/issues"
        );
        assert_eq!(view.technical.len(), 1);
    }

    #[test]
    fn the_review_says_what_it_is_and_has_its_install_button() {
        let view = install_view(&picked_a_provider());
        assert_eq!(view.kind, CardKind::Review);
        assert_eq!(view.current_pill, 1);
        assert_eq!(view.title_before, "Review: install dbeaver");
        assert_eq!(
            view.body,
            "Nothing will be removed. This is the exact list pacman would install."
        );
        assert_eq!(view.primary, button("Install 4 packages", true));
        assert_eq!(view.primary_note, "");
        assert_eq!(view.hint, "Your desktop asks for your password once.");
        assert_eq!(view.secondary, button("Back", true));
        assert_eq!(view.focus, FocusTarget::List);
        assert_eq!(view.unchanged, "");
    }

    #[test]
    fn one_package_is_counted_in_the_singular_and_with_no_question_back_goes_to_details() {
        let view = reviewing(vec![item("dbeaver", Role::Target, 10, 20, None)]);
        assert_eq!(view.primary, button("Install 1 package", true));
        assert_eq!(view.secondary, button("Back to details", true));
    }

    #[test]
    fn each_row_says_why_it_is_there_in_pacmans_order() {
        let view = install_view(&picked_a_provider());
        assert_eq!(
            view.rows,
            [
                // A provider that was never asked about is only needed.
                row(
                    "java-common",
                    "Needed by what you're installing",
                    "2 kB",
                    false
                ),
                row("jre21-openjdk", "You picked this", "3.0 MB", true),
                row(
                    "nss",
                    "Needed by what you're installing",
                    "Already downloaded",
                    false
                ),
                row("dbeaver", "You asked for this", "100.0 MB", true),
            ]
        );
    }

    #[test]
    fn a_group_member_kept_in_the_question_was_picked() {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::NeedsAnswers(vec![group(
                &[("kwin", None)],
            )]))),
        );
        let ticket = model.go_on().unwrap();
        let plan = plan_of(vec![item("kwin", Role::Target, 10, 20, None)]);
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::Ready(plan))),
        );
        let view = install_view(&model);
        assert_eq!(view.title_before, "Review: install plasma");
        assert_eq!(view.rows, [row("kwin", "You picked this", "10 B", true)]);
    }

    #[test]
    fn back_from_the_review_returns_to_the_question_with_the_pick_kept() {
        let mut model = picked_a_provider();
        assert_eq!(model.back(), crate::install_model::Back::Stayed);
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Provider);
        assert!(view.options[1].checked);
    }

    #[test]
    fn the_tiles_count_the_packages_the_download_and_the_extra_disk_space() {
        let view = install_view(&picked_a_provider());
        assert_eq!(
            view.tiles,
            [
                tile("Packages", "4", ""),
                tile("Download", "103.0", "MB"),
                tile("Extra disk space", "134.4", "MB"),
            ]
        );
    }

    #[test]
    fn with_everything_cached_there_is_nothing_to_download() {
        let view = reviewing(vec![item("dbeaver", Role::Target, 0, 2_000_000, None)]);
        assert_eq!(
            view.tiles[1],
            TileView {
                words: true,
                ..tile("Download", "Nothing to download", "")
            }
        );
        assert_eq!(view.rows[0].size, "Already downloaded");
    }

    #[test]
    fn extra_disk_space_is_the_new_sizes_less_what_is_installed_now() {
        // An upgrade of 2 MB over 1 MB, and a new package of 500 kB.
        let view = reviewing(vec![
            item("dbeaver", Role::Target, 10, 2_000_000, Some(1_000_000)),
            item("nss", Role::Dependency, 10, 500_000, None),
        ]);
        assert_eq!(view.tiles[2], tile("Extra disk space", "1.5", "MB"));
    }

    #[test]
    fn a_reinstall_takes_no_extra_disk_space() {
        let view = reviewing(vec![item(
            "dbeaver",
            Role::Target,
            0,
            2_000_000,
            Some(2_000_000),
        )]);
        assert_eq!(view.tiles[2], tile("Extra disk space", "0", "B"));
    }

    #[test]
    fn a_smaller_result_is_disk_space_freed_with_a_positive_number() {
        let view = reviewing(vec![item(
            "dbeaver",
            Role::Target,
            10,
            1_000_000,
            Some(3_100_000),
        )]);
        assert_eq!(view.tiles[2], tile("Disk space freed", "2.1", "MB"));
        assert_eq!(
            view.technical[1],
            "The Disk space freed total is added up from pacman's rounded figures."
        );
    }

    #[test]
    fn the_technical_details_keep_pacmans_words() {
        let view = reviewing(vec![
            item("nss", Role::Dependency, 0, 20, None),
            item("dbeaver", Role::Target, 3_337_523, 20, None),
        ]);
        assert_eq!(
            view.technical,
            [
                "extra/nss 1.0-1 · download 0 bytes · Installed Size : nss KiB",
                "extra/dbeaver 1.0-1 · download 3337523 bytes · Installed Size : dbeaver KiB",
                "The Extra disk space total is added up from pacman's rounded figures.",
                "pacman counts in MiB (1 MiB = 1,048,576 bytes)",
            ]
        );
    }

    #[test]
    fn a_plan_that_updates_the_system_never_reaches_the_review_yet() {
        let mut plan = plan_of(vec![item("zsh", Role::Update, 10, 20, Some(20))]);
        plan.decision = InstallDecision::MustUpdateSystem {
            count: 1,
            ignored: 0,
        };
        let view = install_view(&answered("dbeaver", Resolution::Ready(plan)));
        assert_eq!(view.kind, CardKind::Stale);
        assert!(view.rows.is_empty() && view.tiles.is_empty());
    }

    #[test]
    fn the_heading_names_a_group_or_counts_packages() {
        let mut model = InstallModel::new();
        model.open_group("plasma");
        assert_eq!(install_view(&model).heading, "Install plasma");
    }

    #[test]
    fn focus_goes_to_the_list_or_else_the_first_usable_button() {
        let list = |questions| install_view(&asking("dbeaver", questions)).focus;
        assert_eq!(
            list(vec![provider("a", &["a1", "a2"], 0)]),
            FocusTarget::List
        );
        assert_eq!(list(vec![installed("zsh", false)]), FocusTarget::List);
        assert_eq!(list(vec![group(&[("a", None)])]), FocusTarget::List);
        // nothing to pick in a group of installed members: the only button
        assert_eq!(
            list(vec![group(&[("a", Some("1-1"))])]),
            FocusTarget::Secondary
        );
        // the stale card's button takes it
        let mut model = InstallModel::new();
        let ticket = model.open(pkg("dbeaver")).unwrap();
        model.done(ticket.number, Ok(WorkAnswer::MustUpdate));
        assert_eq!(install_view(&model).focus, FocusTarget::Primary);
        assert_eq!(
            install_view(&asking("vlc", vec![installed("vlc", true)])).focus,
            FocusTarget::Secondary
        );
        assert_eq!(
            install_view(&asking(
                "dbeaver",
                vec![installed("vlc", true), provider("a", &["a1", "a2"], 0)]
            ))
            .focus,
            FocusTarget::Primary
        );
        let renamed = blocked(
            "cron",
            vec![Blocker::ReplacedBy {
                requested: pkg("cron"),
                by: vec![pkg("cronie")],
            }],
        );
        assert_eq!(install_view(&renamed).focus, FocusTarget::Primary);
    }

    #[test]
    fn every_new_card_carries_a_new_focus_number() {
        let mut model = asking(
            "dbeaver",
            vec![
                provider("a", &["a1", "a2"], 0),
                provider("b", &["b1", "b2"], 0),
            ],
        );
        let before = install_view(&model).focus_serial;
        model.go_on();
        assert_ne!(before, install_view(&model).focus_serial);
    }

    #[test]
    fn the_card_says_which_lists_were_used_when_they_are_not_fresh() {
        let shown = |why, age_days| {
            let mut model = InstallModel::new();
            let ticket = model.open(pkg("dbeaver")).expect("starts at once");
            model.lists_checked(ticket.number, Some(ListsNote { why, age_days }));
            model.done(
                ticket.number,
                Ok(WorkAnswer::Resolved(Resolution::Ready(plan(1)))),
            );
            install_view(&model).lists_note
        };
        assert_eq!(
            shown(NotFresh::Unavailable, Some(0)),
            "Checked with the package lists updated today."
        );
        assert_eq!(
            shown(NotFresh::Unavailable, Some(1)),
            "Checked with the package lists updated 1 day ago."
        );
        assert_eq!(
            shown(NotFresh::Unavailable, None),
            "Checked with the package lists already on this computer."
        );
        assert_eq!(
            shown(NotFresh::Busy, Some(12)),
            "Checked with the package lists updated 12 days ago. \
             Another refresh of the package lists is still running."
        );
        assert_eq!(
            shown(NotFresh::Failed, Some(3)),
            "Checked with the package lists updated 3 days ago. Couldn't get newer ones."
        );
    }

    #[test]
    fn with_fresh_lists_there_is_no_note() {
        let model = answered("dbeaver", Resolution::Ready(plan(1)));
        assert_eq!(install_view(&model).lists_note, "");
    }

    fn ended_with(notices: &[Notice], kind: ErrorKind) -> InstallView {
        let (mut model, number) = installing();
        for notice in notices {
            model.job_event(number, Event::Notice(*notice));
        }
        model.job_ended(number, JobEnd::Finished(Outcome::Error(kind)));
        install_view(&model)
    }

    /// WBS 6.22: the install met the helper's `DatabaseLocked` while pacman's `db.lck` was `age`.
    fn locked_with(age: LockAge) -> InstallView {
        let (mut model, number) = installing();
        model.set_lock_age(age);
        model.job_ended(
            number,
            JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)),
        );
        install_view(&model)
    }

    #[test]
    fn a_locked_install_names_the_lock_by_its_age_and_shows_its_commands() {
        for age in [LockAge::Absent, LockAge::LeftBehind, LockAge::MaybeInUse] {
            let view = locked_with(age);
            let words = crate::failure_words::locked_words(age);
            assert_eq!(view.kind, CardKind::Alert, "{age:?}");
            assert_eq!(view.body, words.body, "{age:?}");
            assert_eq!(view.commands, words.commands, "{age:?}");
        }
        assert!(
            ended_with(&[], ErrorKind::VersionMismatch)
                .commands
                .is_empty()
        );
        assert!(
            locked_with(LockAge::LeftBehind)
                .body
                .contains("older than the last restart")
        );
    }

    /// WBS 6.20.
    #[test]
    fn a_refused_downgrade_is_its_own_card_with_no_advice() {
        let view = ended_with(
            &[],
            ErrorKind::DowngradeNotSupported(Downgrade {
                package: Details::from_raw("jre-openjdk"),
                installed: Details::from_raw("26-1"),
                new: Details::from_raw("25-1"),
            }),
        );
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(
            view.title_before,
            "This would install an older version of jre-openjdk"
        );
        assert_eq!(
            view.body,
            "Your jre-openjdk 26-1 is newer than the repositories' 25-1, usually because it came from a testing \
             repository or was built by hand. Tidewise doesn't downgrade packages, so nothing was changed."
        );
        assert!(view.technical.is_empty());
        assert!(!view.body.contains("pacman"));
    }

    /// Review R-01 of 6.20a, the human's words; the `DBPath` found goes under the technical details.
    #[test]
    fn a_moved_database_says_so_and_names_the_path_under_the_technical_details() {
        let view = ended_with(
            &[],
            ErrorKind::UnsupportedDatabaseLocation(Details::from_raw("DBPath = /srv/db")),
        );
        assert_eq!(
            view.body,
            "Tidewise only supports pacman's standard database location for now. Nothing was changed."
        );
        assert_eq!(view.technical, ["DBPath = /srv/db"]);
    }

    #[test]
    fn unrecognised_output_shows_pacmans_lines_under_the_technical_details() {
        let view = ended_with(
            &[],
            ErrorKind::UnrecognisedOutput(Details::from_raw("warning: new\nsecond line")),
        );
        assert_eq!(
            view.body,
            "Tidewise didn't recognise part of pacman's output, so it stopped. Nothing was changed."
        );
        assert_eq!(view.technical, ["warning: new", "second line"]);
    }

    #[test]
    fn a_failed_download_of_an_install_says_so() {
        let text =
            include_str!("../../../tests/fixtures/pacman/container/download-su-refused.stderr");
        let view = ended_with(
            &[Notice::PackagesNotInstalled(1)],
            ErrorKind::PacmanFailed(Details::from_raw(text)),
        );
        assert_eq!(view.title_before, "Tidewise couldn't install dbeaver");
        assert_eq!(
            view.body,
            "Tidewise couldn't download the packages. Your connection may be slow or a mirror may be down. Nothing \
             was changed."
        );
        assert_eq!(view.technical, text.lines().collect::<Vec<_>>());
    }

    /// WBS 6.7a: pacman's measured failures and the helper's own stops have their own words on the install card.
    #[test]
    fn a_measured_failure_and_a_helper_stop_get_their_own_words_on_the_install_card() {
        use tidewise_helper_protocol::StopReason;
        let trust = include_str!(
            "../../../tests/fixtures/pacman-failure/signature-unknown-trust.real.stderr"
        );
        let view = ended_with(&[], ErrorKind::PacmanFailed(Details::from_raw(trust)));
        assert_eq!(view.title_before, "Tidewise couldn't install dbeaver");
        assert_eq!(
            view.body,
            "A package's signature couldn't be trusted, usually because your system's list of trusted keys is out of date. Nothing was changed. Run this in a terminal, then try again in Tidewise:"
        );
        assert_eq!(
            view.commands,
            ["sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su"]
        );
        assert_eq!(view.technical, trust.lines().collect::<Vec<_>>());

        let bug = ended_with(&[], ErrorKind::HelperStopped(StopReason::OutputTooLong));
        assert_eq!(bug.title_before, "Tidewise couldn't install dbeaver");
        assert_eq!(
            bug.body,
            "This looks like a problem in Tidewise. Nothing was changed. Please report it."
        );
        assert_eq!(bug.report, REPORT);
        assert_eq!(
            bug.technical,
            ["Helper code: output_too_long \u{2014} pacman printed more than the helper reads."]
        );
        // Only a problem of Tidewise's own asks for a report.
        let folder = ended_with(
            &[],
            ErrorKind::HelperStopped(StopReason::WorkFolderUnusable),
        );
        assert_eq!(folder.report, "");
        assert!(folder.commands.is_empty());

        let mismatch = ended_with(&[], ErrorKind::VersionMismatch);
        assert_eq!(
            mismatch.body,
            "Tidewise was updated while it was open. Close it and open it again. Nothing was changed."
        );
        // A full disk part way: never "nothing", and no restart advice on an install.
        let disk = include_str!("../../../tests/fixtures/pacman-failure/disk-after.real.stderr");
        let half = ended_with(&[], ErrorKind::PacmanFailed(Details::from_raw(disk)));
        assert!(half.body.ends_with(
            "Free some space, then see the troubleshooting guide (a half-written package). Check Apps to see what \
            is installed.\nSee the troubleshooting guide: /usr/share/doc/tidewise/troubleshooting.md, or on \
            Tidewise's GitHub page (github.com/Cyber-Programmer/tidewise)."
        ));
        assert!(!half.body.contains("Nothing"), "{}", half.body);
        assert!(!half.body.contains("restart"), "{}", half.body);
    }

    /// Review 6.7a R-04: words that already say what changed still pass on the one notice that is about something else.
    #[test]
    fn a_failure_with_proven_words_still_says_the_journal_entry_was_not_written() {
        let text =
            include_str!("../../../tests/fixtures/pacman-failure/conflict-unowned.real.stderr");
        let view = ended_with(
            &[Notice::AuditEntryNotWritten],
            ErrorKind::PacmanFailed(Details::from_raw(text)),
        );
        assert!(
            view.body
                .starts_with("A file this package wants to install")
        );
        assert!(
            view.body.ends_with(
                "\nThe helper could not write its entry in the system journal. The package manager's own log still \
                 records every change."
            ),
            "{}",
            view.body
        );
        // Nothing else is added to words that say it all.
        assert_eq!(view.body.matches('\n').count(), 1, "{}", view.body);
    }

    #[test]
    fn an_install_that_installed_nothing_or_met_a_lock_says_so() {
        let view = ended_with(
            &[Notice::PackagesNotInstalled(1)],
            ErrorKind::PacmanFailed(Details::from_raw("error: x")),
        );
        assert!(
            view.body.ends_with("\nNothing was installed."),
            "{}",
            view.body
        );
        let locked = ended_with(&[], ErrorKind::DatabaseLocked);
        assert!(locked.body.starts_with("Another update is still running"));
    }

    #[test]
    fn a_job_is_running_from_the_start_of_the_install_to_its_end() {
        let (mut model, number) = installing();
        assert!(model.job_running());
        model.job_ended(number, JobEnd::PromptClosed);
        assert!(!model.job_running());
    }

    mod reattached {
        use super::*;
        use crate::reattach::{Answer, Reattached, next};
        use crate::reattach_view::{
            finished_body, finished_title, local_time, ran_while_closed, still_running,
        };
        use tidewise_helper_protocol::{Action, Install, JobStatus, parse_status};

        /// The fixture's job, as an install of zsh.
        fn status(outcome: Option<Outcome>) -> JobStatus {
            let text = include_str!("../../../tests/fixtures/helper-status/running.json");
            let mut status = parse_status(text.as_bytes()).unwrap();
            let Action::UpdateSystem(update) = status.action.clone() else {
                panic!("the fixture is an update");
            };
            status.action = Action::Install(Install {
                targets: vec![tidewise_helper_protocol::PackageRef {
                    repo: "extra".to_string(),
                    name: "zsh".to_string(),
                }],
                providers: Vec::new(),
                transaction: update.transaction,
            });
            status.finished_at = outcome.is_some().then_some(status.started_at + 60);
            status.outcome = outcome;
            status
        }

        fn shown(card: Reattached) -> InstallView {
            let mut model = InstallModel::new();
            assert!(model.show_reattached(card));
            install_view(&model)
        }

        fn after(current: Option<Reattached>, answer: Answer) -> Reattached {
            next(current, answer, "0").now.unwrap()
        }

        fn labels(view: &InstallView) -> (Option<&str>, Option<&str>) {
            fn label(button: &Option<ButtonView>) -> Option<&str> {
                button.as_ref().map(|b| b.label.as_str())
            }
            (label(&view.primary), label(&view.secondary))
        }

        #[test]
        fn a_watched_install_is_the_progress_card_with_no_button() {
            let status = status(None);
            let view = shown(after(None, Answer::Watch(Box::new(status.clone()))));
            assert!(view.open);
            assert_eq!(view.kind, CardKind::Progress);
            assert_eq!(
                (view.heading.as_str(), view.crumb.as_str()),
                ("Installing zsh", "zsh")
            );
            assert_eq!(view.current_pill, 2);
            assert_eq!(view.title_before, "Installing 2 of 2");
            assert_eq!(
                view.status_line,
                still_running(&status.action, &local_time(status.started_at))
            );
            assert_eq!(labels(&view), (None, None));
        }

        #[test]
        fn an_install_found_over_says_when_and_offers_its_lines() {
            let done = status(Some(Outcome::Ok));
            let view = shown(after(None, Answer::Ended(Box::new(done.clone()))));
            assert_eq!(view.kind, CardKind::Done);
            assert_eq!(
                view.title_before,
                finished_title(&done.action, &local_time(done.started_at))
            );
            assert_eq!(
                view.body,
                finished_body(&done.action, &local_time(done.finished_at.unwrap()))
            );
            assert_eq!(labels(&view), (Some("OK"), None));
            assert!(view.panel.offer_details);

            let unknown = status(None);
            let view = shown(after(None, Answer::Unknown(Box::new(unknown.clone()))));
            assert_eq!(view.kind, CardKind::Alert);
            assert_eq!(view.title_before, "The result of installing zsh is unknown");
            assert!(view.body.starts_with(&ran_while_closed(
                &unknown.action,
                &local_time(unknown.started_at),
                None
            )));
            assert_eq!(labels(&view), (Some("OK"), None));
        }

        #[test]
        fn a_reattached_install_with_a_skipped_after_check_claims_no_result() {
            let mut done = status(Some(Outcome::Ok));
            done.notices = vec![Notice::RemovalCheckSkipped];
            let when = local_time(done.finished_at.unwrap());

            let view = shown(after(None, Answer::Ended(Box::new(done.clone()))));
            assert_eq!(view.title_before, "pacman finished");
            assert_eq!(
                view.body,
                format!(
                    "{}\npacman reported success.",
                    ran_while_closed(&done.action, &local_time(done.started_at), Some(&when))
                )
            );
            assert_eq!(view.check_note, crate::job_view::CHECK_SKIPPED);

            let watching = after(None, Answer::Watch(Box::new(status(None))));
            let view = shown(after(Some(watching), Answer::Ended(Box::new(done))));
            assert_eq!(view.title_before, "pacman finished");
            assert_eq!(view.body, "pacman reported success.");
            assert_eq!(view.check_note, crate::job_view::CHECK_SKIPPED);
        }

        #[test]
        fn an_install_watched_to_its_end_has_the_usual_words() {
            let watching = after(None, Answer::Watch(Box::new(status(None))));
            let done = after(
                Some(watching.clone()),
                Answer::Ended(Box::new(status(Some(Outcome::Ok)))),
            );
            let view = shown(done);
            assert_eq!(view.title_before, "zsh is installed");
            assert_eq!(labels(&view), (Some("Done"), None));

            let failed = status(Some(Outcome::Error(ErrorKind::DatabaseLocked)));
            let view = shown(after(Some(watching), Answer::Ended(Box::new(failed))));
            assert_eq!(view.title_before, "Tidewise couldn't install zsh");
            assert!(!view.body.contains("closed"));
            assert_eq!(labels(&view), (Some("OK"), None));
        }
    }

    // ---- the limit of one install (WBS 6.12, review 6.4b R-08) ----

    fn big_group(count: usize) -> InstallModel {
        let names: Vec<String> = (0..count).map(|i| format!("pkg{i}")).collect();
        let members: Vec<(&str, Option<&str>)> =
            names.iter().map(|name| (name.as_str(), None)).collect();
        asking("plasma", vec![group(&members)])
    }

    #[test]
    fn up_to_the_limit_there_is_no_note() {
        let view = install_view(&big_group(100));
        assert_eq!(view.selection_text, "100 of 100 selected");
        assert_eq!(view.limit_note, "");
        assert_eq!(view.primary, button("Continue with 100 packages", true));
    }

    #[test]
    fn over_the_limit_an_amber_note_goes_under_the_count_and_continue_stays_enabled() {
        let view = install_view(&big_group(193));
        assert_eq!(view.selection_text, "193 of 193 selected");
        assert_eq!(
            view.limit_note,
            "Tidewise installs up to 100 packages at once."
        );
        assert_eq!(view.primary, button("Continue with 193 packages", true));
    }

    #[test]
    fn after_continue_is_pressed_the_note_says_how_many_to_untick_and_follows_the_ticks() {
        let mut model = big_group(193);
        assert_eq!(model.go_on(), None);
        assert_eq!(
            install_view(&model).limit_note,
            "Untick at least 93 to continue. You can install the rest afterwards."
        );
        model.toggle(0);
        assert_eq!(
            install_view(&model).limit_note,
            "Untick at least 92 to continue. You can install the rest afterwards."
        );
        for index in 1..92 {
            model.toggle(index);
        }
        assert_eq!(
            install_view(&model).limit_note,
            "Untick at least 1 to continue. You can install the rest afterwards."
        );
        model.toggle(92);
        // At the limit the note is gone.
        assert_eq!(install_view(&model).limit_note, "");
    }

    #[test]
    fn a_plan_over_the_limit_that_got_through_is_a_card_that_says_what_to_do() {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        let mut plan = plan(1);
        plan.targets = (0..193).map(|i| pkg(&format!("pkg{i}"))).collect();
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::Ready(plan))),
        );
        let view = install_view(&model);
        assert_eq!(view.kind, CardKind::Alert);
        assert_eq!(view.title_before, "Too many packages to install at once");
        assert_eq!(
            view.body,
            "You chose 193 packages, and Tidewise installs up to 100 at once. \
             Go back, untick at least 93, and install the rest afterwards."
        );
        assert_eq!(
            view.unchanged,
            "Nothing was installed and nothing on your system changed."
        );
        assert_eq!(
            view.technical,
            ["request not sent: targets: too many (193, at most 100)"]
        );
        assert_eq!(view.primary, None);
        assert!(view.secondary.is_some());
    }

    // ---- the done card for a group (WBS 6.12, review 6.4b R-09) ----

    /// plasma opened as a group of these members (`None` = not installed), the first `unticked` ones unticked,
    /// then installed to its end.
    fn group_installed(members: &[(&str, Option<&str>)], unticked: &[usize]) -> InstallView {
        group_installed_with(members, unticked, &[])
    }

    fn group_installed_with(
        members: &[(&str, Option<&str>)],
        unticked: &[usize],
        notices: &[Notice],
    ) -> InstallView {
        let mut model = InstallModel::new();
        let ticket = model.open_group("plasma").unwrap();
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::NeedsAnswers(vec![group(
                members,
            )]))),
        );
        for index in unticked {
            model.toggle(*index);
        }
        let ticket = model.go_on().expect("a resolve");
        let ready = plan_of(vec![item("dbeaver", Role::Target, 10, 20, None)]);
        model.done(
            ticket.number,
            Ok(WorkAnswer::Resolved(Resolution::Ready(ready))),
        );
        let number = model.start_install().expect("a job").number;
        for notice in notices {
            model.job_event(number, Event::Notice(*notice));
        }
        model.job_ended(number, JobEnd::Finished(Outcome::Ok));
        install_view(&model)
    }

    #[test]
    fn a_group_installed_in_part_says_how_many_packages_came_from_it() {
        let members = [("a", None), ("b", None), ("c", None), ("d", None)];
        let view = group_installed(&members, &[0]);
        assert_eq!(view.title_before, "3 packages from plasma are installed");
        assert_eq!(
            view.body,
            "3 packages from plasma are installed and ready to use."
        );
        let view = group_installed(&members, &[0, 1, 2]);
        assert_eq!(view.title_before, "1 package from plasma is installed");
    }

    #[test]
    fn a_group_with_a_skipped_after_check_is_not_said_to_be_installed() {
        let members = [("a", None), ("b", None), ("c", None), ("d", None)];
        for unticked in [&[0][..], &[][..]] {
            let view = group_installed_with(&members, unticked, &[Notice::RemovalCheckSkipped]);
            assert_eq!(view.title_before, "pacman finished");
            assert_eq!(view.body, "pacman reported success.");
            assert_eq!(view.check_note, crate::job_view::CHECK_SKIPPED);
        }
    }

    #[test]
    fn a_group_installed_whole_keeps_its_words() {
        let members = [("a", None), ("b", None), ("c", None)];
        let view = group_installed(&members, &[]);
        assert_eq!(view.title_before, "plasma is installed");
        assert_eq!(view.body, "plasma is installed and ready to use.");
        // Members that were installed before are not ticked, and not missing from the words.
        let members = [("a", None), ("b", Some("1-1")), ("c", None)];
        let view = group_installed(&members, &[]);
        assert_eq!(view.title_before, "plasma is installed");
    }
}
