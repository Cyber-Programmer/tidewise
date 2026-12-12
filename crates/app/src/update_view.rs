//! Turns the `UpdateModel` into the exact words and flags the update screen shows (WBS 6.5). No Slint types here, so
//! every string the window displays is unit-tested. Blocked-card, skipped, held and refusal words are the human's
//! (board M4UpdateSystem).

use crate::failure_words::{
    AFTER_UNKNOWN_RESULT, CANNOT_PROTECT_JOB, CHECK_LOCK_IN_USE, NO_POLKIT_AGENT, NOT_ASKED,
    NOT_AUTHORISED, REPORT, Screen, Title, failure_words, nothing_installed, notice_line,
    unknown_result_words,
};
use crate::helper_run::JobEnd;
use crate::install_view::{
    ButtonView, FocusTarget, ReviewRow, StageView, TileView, download_tile, lists_note, size_tile,
    technical_item,
};
use crate::job::{Job, JobFailure};
use crate::job_view::{CONFIRM_NOTE, JobKind, JobPanel, job_card};
use crate::reattach::{LockAge, Over, Reattached, Watching, transaction_of};
use crate::reattach_view::{
    CANNOT_STOP, FINISHED_WELL, JOB_FINISHED, JOB_RUNNING, JOB_UNKNOWN, busy_words, finished_body,
    finished_title, local_time, ran_while_closed, still_running,
};
use crate::size_text::format_size;
use crate::update_model::{Phase, UpdateModel};
use crate::update_words::{
    HELD_TITLE, HELD_WARNING, LISTS_CHANGED, NEWS_LINE, NOTHING_REMOVED, RESTART_LINE, UP_TO_DATE,
    block_technical, block_words, held_line, needs_restart,
};
use tidewise_helper_protocol::{Action, ErrorKind, Notice, Outcome, RemovalRefusal};
use tidewise_pacman::{PlanItem, UpdatePlan};

/// Which card fills the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateKind {
    /// Nothing asked yet: "Check for updates".
    #[default]
    Start,
    Checking,
    Review,
    UpToDate,
    /// A held package, a conflict or a pick: nothing can be updated here.
    Blocked,
    /// The check failed, or the update did.
    Alert,
    Progress,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateView {
    pub kind: UpdateKind,
    /// Over the title: that this job was found, not started, here.
    pub status_line: String,
    pub title: String,
    pub body: String,
    /// What to run in a terminal, or empty.
    pub advice: String,
    /// Commands the card names, each shown on a line of its own with a Copy button (WBS 6.22).
    pub commands: Vec<String>,
    /// Words that follow the command rows (WBS 6.7b), or empty.
    pub after_commands: String,
    /// Review: updates, download, disk.
    pub tiles: Vec<TileView>,
    /// Every package the update installs, in pacman's order.
    pub rows: Vec<ReviewRow>,
    /// Empty when nothing is held.
    pub held_title: String,
    pub held_lines: Vec<String>,
    pub held_warning: String,
    /// "Nothing will be removed.", the news line, and what is said about older or changed lists.
    pub notes: Vec<String>,
    pub primary: Option<ButtonView>,
    pub secondary: Option<ButtonView>,
    pub primary_note: String,
    pub hint: String,
    pub technical: Vec<String>,
    pub stages: Vec<StageView>,
    pub percent: u8,
    pub percent_text: String,
    /// No real percentage is known: the bar moves instead.
    pub indeterminate: bool,
    /// What the running card says under the bar.
    pub panel: JobPanel,
    /// The review only: what to know before the password is asked.
    pub confirm_note: String,
    pub attention: bool,
    pub focus: FocusTarget,
    pub focus_serial: u32,
}

pub fn update_view(model: &UpdateModel) -> UpdateView {
    let mut view = UpdateView {
        focus_serial: model.focus_serial(),
        ..UpdateView::default()
    };
    match model.phase() {
        Phase::Closed => {
            view.title = HEADING.to_string();
            view.body = "See what a full update would change before anything happens.".to_string();
            view.primary = button("Check for updates");
        }
        Phase::Checking => {
            view.kind = UpdateKind::Checking;
            view.title = "Refreshing package lists…".to_string();
            view.body = "Nothing on your system is changed.".to_string();
            view.secondary = button("Cancel");
        }
        Phase::Review(plan) => review(&mut view, model, plan),
        Phase::UpToDate(plan) => {
            view.kind = UpdateKind::UpToDate;
            view.title = UP_TO_DATE.to_string();
            held(&mut view, plan);
            view.notes.extend(model.lists_note().map(lists_note));
            view.primary = button("Check again");
        }
        Phase::Blocked(block) => {
            let words = block_words(block);
            view.kind = UpdateKind::Blocked;
            view.title = words.title;
            view.body = words.body;
            view.advice = words.advice;
            view.technical = block_technical(block);
            view.primary = button("Check again");
            view.secondary = button("Close");
        }
        Phase::Failed { text } => {
            view.kind = UpdateKind::Alert;
            view.title.clone_from(&text.title);
            view.body.clone_from(&text.body);
            view.technical = vec![text.technical.clone()];
            view.primary = button("Check again");
            view.secondary = button("Close");
        }
        Phase::Updating(running) => progress(&mut view, &running.job, &running.plan),
        Phase::Updated { notices, restart } => done(&mut view, notices, *restart, model.listed()),
        Phase::UpdateFailed(failure) => {
            failed(&mut view, failure, model.listed(), model.lock_age())
        }
        Phase::Reattached(card) => reattached(&mut view, card),
    }
    view.focus = match view.kind {
        UpdateKind::Review => FocusTarget::List,
        _ if view.primary.is_some() => FocusTarget::Primary,
        _ => FocusTarget::Secondary,
    };
    view
}

const HEADING: &str = "Update system";

fn button(label: &str) -> Option<ButtonView> {
    Some(ButtonView {
        label: label.to_string(),
        enabled: true,
    })
}

/// What the update leaves alone: what `IgnorePkg` holds.
fn held(view: &mut UpdateView, plan: &UpdatePlan) {
    if !plan.held_back.is_empty() {
        view.held_title = HELD_TITLE.to_string();
        view.held_lines = plan.held_back.iter().map(held_line).collect();
        view.held_warning = HELD_WARNING.to_string();
    }
}

fn review(view: &mut UpdateView, model: &UpdateModel, plan: &UpdatePlan) {
    view.kind = UpdateKind::Review;
    view.title = "Review the update".to_string();
    view.rows = plan.items.iter().map(row).collect();
    let count = view.rows.len();
    let change = plan.size_change();
    let disk = if change < 0 {
        "Disk space freed"
    } else {
        "Extra disk space"
    };
    view.tiles = vec![
        TileView {
            label: "Packages".to_string(),
            number: count.to_string(),
            ..TileView::default()
        },
        download_tile(plan.download_total()),
        size_tile(disk, change.unsigned_abs()),
    ];
    held(view, plan);
    if model.lists_changed() {
        view.notes.push(LISTS_CHANGED.to_string());
    }
    view.notes.push(NOTHING_REMOVED.to_string());
    view.notes.push(NEWS_LINE.to_string());
    view.notes.extend(model.lists_note().map(lists_note));
    if !plan.asked {
        view.notes.push(NOT_ASKED.to_string());
    }
    view.technical = plan.items.iter().map(technical_item).collect();
    view.technical
        .push("pacman counts in MiB (1 MiB = 1,048,576 bytes)".to_string());
    let noun = if count == 1 { "package" } else { "packages" };
    view.primary = button(&format!("Update {count} {noun}"));
    view.confirm_note = CONFIRM_NOTE.to_string();
    view.secondary = button("Cancel");
    view.hint = "Your desktop asks for your password once.".to_string();
    if model.prompt_was_closed() {
        view.primary_note = "The password prompt was closed. Nothing was changed.".to_string();
    }
}

fn row(item: &PlanItem) -> ReviewRow {
    let version = match &item.installed_version {
        Some(old) => format!("{old} → {}", item.version),
        None => item.version.clone(),
    };
    let what = if item.installed_version.is_some() {
        "Update"
    } else {
        "New"
    };
    let current = item.current_size.unwrap_or(0);
    let sign = if item.installed_size < current {
        '-'
    } else {
        '+'
    };
    let change = format_size(item.installed_size.abs_diff(current));
    ReviewRow {
        name: item.package.name.clone(),
        version,
        why: format!("{what}, {sign}{change} on disk"),
        size: if item.download_size == 0 {
            "Already downloaded".to_string()
        } else {
            format_size(item.download_size)
        },
        bold: false,
    }
}

/// A job this app did not start (WBS 6.25b). Nothing here acts on it.
fn reattached(view: &mut UpdateView, card: &Reattached) {
    match card {
        // A removal has no screen of its own yet (M5, batch D): a neutral card, never an update's words.
        Reattached::Watching(watching) if matches!(watching.action, Action::Remove(_)) => {
            removal_running(view, watching);
        }
        Reattached::Over(over) if matches!(over.action, Action::Remove(_)) => {
            removal_over(view, over);
        }
        Reattached::Watching(watching) => {
            view.kind = UpdateKind::Progress;
            let card = job_card(&watching.job, JobKind::Update, &watching.items, None);
            view.status_line = still_running(&watching.action, &local_time(watching.id.started_at));
            view.title = card.title;
            view.body = card.body;
            view.hint = card.hint;
            view.stages = card.stages;
            view.percent = card.percent;
            view.percent_text = card.percent_text;
            view.indeterminate = card.indeterminate;
            view.panel = card.panel;
        }
        Reattached::Over(over) => ended(view, over),
        Reattached::Busy { why, .. } => {
            let words = busy_words(*why);
            // "Starting" is nothing to warn about: the app looks again by itself.
            view.kind = if words.check_again {
                UpdateKind::Alert
            } else {
                UpdateKind::Checking
            };
            view.title = words.title.to_string();
            view.body = words.body.to_string();
            view.commands = words.commands.iter().map(ToString::to_string).collect();
            if words.check_again {
                view.primary = button("Check again");
            }
        }
    }
}

/// A running removal: what it is and since when, pacman's lines, and no figure or stage of an update.
fn removal_running(view: &mut UpdateView, watching: &Watching) {
    let card = job_card(&watching.job, JobKind::Update, &[], None);
    view.kind = UpdateKind::Progress;
    view.status_line = still_running(&watching.action, &local_time(watching.id.started_at));
    view.title = JOB_RUNNING.to_string();
    view.hint = CANNOT_STOP.to_string();
    view.indeterminate = true;
    view.panel = JobPanel {
        status: card.panel.status,
        keep_on: true,
        details_open: card.panel.details_open,
        details: card.panel.details,
        ..JobPanel::default()
    };
}

/// A removal that is over: how it ended and what the helper noticed, in the protocol's own words. It is only closed.
fn removal_over(view: &mut UpdateView, over: &Over) {
    let finished = over.finished_at.map(local_time);
    let mut lines = Vec::new();
    if over.while_closed {
        let started = local_time(over.id.started_at);
        lines.push(ran_while_closed(
            &over.action,
            &started,
            finished.as_deref(),
        ));
    }
    let notices = over.notices.iter().map(Notice::plain_text);
    view.title = JOB_FINISHED.to_string();
    view.attention = over
        .notices
        .iter()
        .any(|notice| *notice != Notice::AuditEntryNotWritten);
    match &over.outcome {
        Some(Outcome::Ok) => {
            view.kind = UpdateKind::Done;
            lines.push(FINISHED_WELL.to_string());
            lines.extend(notices);
        }
        Some(Outcome::Error(kind)) => {
            view.kind = UpdateKind::Alert;
            lines.push(kind.plain_text().to_string());
            lines.extend(notices);
            view.technical = technical_of(kind);
        }
        None => {
            view.kind = UpdateKind::Alert;
            view.title = JOB_UNKNOWN.to_string();
            lines.push(unknown_result_words("job"));
            view.commands = vec![CHECK_LOCK_IN_USE.to_string()];
            view.after_commands = AFTER_UNKNOWN_RESULT.to_string();
            for notice in notices {
                add_line(view, &notice);
            }
        }
    }
    view.body = lines.join("\n");
    view.primary = button("OK");
    view.panel.offer_details = !over.lines.is_empty();
    view.panel.details_open = over.details_open;
    if over.details_open {
        view.panel.details = over.lines.join("\n");
    }
}

/// What goes under "Technical details" for an error: pacman's own words, or the helper's fixed ones.
fn technical_of(kind: &ErrorKind) -> Vec<String> {
    let text = match kind {
        ErrorKind::PacmanFailed(details)
        | ErrorKind::UnrecognisedOutput(details)
        | ErrorKind::UnsupportedDatabaseLocation(details) => details.as_str().to_string(),
        ErrorKind::HelperStopped(reason) => reason.technical_text(),
        ErrorKind::RemovalRefused(RemovalRefusal::Protected(found)) => {
            found.package.as_str().to_string()
        }
        _ => String::new(),
    };
    text.lines().map(str::to_string).collect()
}

/// A job that is over: the usual done or failed card; one that ran while the app was closed says so, offers pacman's
/// lines and is only acknowledged.
fn ended(view: &mut UpdateView, over: &Over) {
    let names = transaction_of(&over.action);
    let listed = names.len();
    let restart = needs_restart(names.iter().map(|item| item.name.as_str()));
    match &over.outcome {
        Some(Outcome::Ok) => done(view, &over.notices, restart, listed),
        Some(outcome) => failed(
            view,
            &JobFailure::Ended {
                end: JobEnd::Finished(outcome.clone()),
                notices: over.notices.clone(),
                step: over.step,
            },
            listed,
            // A job that ended while this app was closed met a lock that may be gone: what is there now is not its.
            LockAge::Absent,
        ),
        None => {
            view.kind = UpdateKind::Alert;
            unknown_result(view);
            view.primary = button("Check again");
            view.secondary = button("Close");
            for notice in &over.notices {
                add_line(view, &notice_line(notice, listed));
            }
        }
    }
    if !over.while_closed {
        return;
    }
    let started = local_time(over.id.started_at);
    let finished = over.finished_at.map(local_time);
    let ran = ran_while_closed(&over.action, &started, finished.as_deref());
    if over.outcome == Some(Outcome::Ok) {
        view.title = finished_title(&over.action, &started);
        // "N packages were updated" only when none is missing or gone.
        let first = match &finished {
            Some(finished) if !view.attention => finished_body(&over.action, finished),
            _ => ran,
        };
        let mut lines = vec![first];
        lines.extend(
            over.notices
                .iter()
                .map(|notice| notice_line(notice, listed)),
        );
        if restart && !nothing_installed(&over.notices, listed) {
            lines.push(RESTART_LINE.to_string());
        }
        view.body = lines.join("\n");
    } else {
        view.body = format!("{ran}\n{}", view.body);
    }
    view.primary = button("OK");
    view.secondary = None;
    view.panel.offer_details = true;
    view.panel.details_open = over.details_open;
    if over.details_open {
        view.panel.details = over.lines.join("\n");
    }
}

/// The running job. There is no button: nothing here can stop it.
fn progress(view: &mut UpdateView, job: &Job, plan: &UpdatePlan) {
    view.kind = UpdateKind::Progress;
    let card = job_card(
        job,
        JobKind::Update,
        &plan.items,
        Some(plan.download_total()),
    );
    view.title = card.title;
    view.body = card.body;
    view.hint = card.hint;
    view.stages = card.stages;
    view.percent = card.percent;
    view.percent_text = card.percent_text;
    view.indeterminate = card.indeterminate;
    view.panel = card.panel;
}

fn done(view: &mut UpdateView, notices: &[Notice], restart: bool, listed: usize) {
    view.kind = UpdateKind::Done;
    // A package missing or gone is worth a warning; a journal entry that was not written is not.
    view.attention = notices.iter().any(|notice| {
        matches!(
            notice,
            Notice::PackagesNotInstalled(_) | Notice::PackagesRemoved(_)
        )
    });
    view.title = if view.attention {
        "The update finished"
    } else {
        UP_TO_DATE
    }
    .to_string();
    let mut lines: Vec<String> = notices
        .iter()
        .map(|notice| notice_line(notice, listed))
        .collect();
    if restart && !nothing_installed(notices, listed) {
        lines.push(RESTART_LINE.to_string());
    }
    view.body = lines.join("\n");
    view.primary = button("Done");
}

fn failed(view: &mut UpdateView, failure: &JobFailure, listed: usize, lock: LockAge) {
    view.kind = UpdateKind::Alert;
    view.title = "Tidewise couldn't update your system".to_string();
    view.primary = button("Check again");
    view.secondary = button("Close");
    let lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    let (end, notices, step) = match failure {
        JobFailure::NotSent(error) => {
            view.body =
                "Tidewise made a request its helper would refuse. Nothing was changed.".to_string();
            view.technical = vec![format!("{error:?}")];
            return;
        }
        JobFailure::Ended { end, notices, step } => (end, notices, *step),
    };
    match end {
        JobEnd::Finished(Outcome::Error(kind)) => {
            let words = failure_words(kind, notices, listed, Screen::Update, lock, step);
            match words.title {
                Title::Default => {}
                Title::Ended => view.title = "The update ended with an error".to_string(),
                Title::Own(title) => view.title = title,
            }
            view.body = words.body;
            view.technical = words.technical;
            view.commands = words.commands;
            if words.report {
                // The update card has no report row of its own: the line goes under the words.
                view.body.push('\n');
                view.body.push_str(REPORT);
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
            view.body =
                "Tidewise's helper is not installed, so Tidewise can't update your system. \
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
        JobEnd::Finished(Outcome::Ok) | JobEnd::PromptClosed => unknown_result(view),
        JobEnd::NoResult {
            exit,
            unreadable,
            stderr,
        } => {
            unknown_result(view);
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

fn unknown_result(view: &mut UpdateView) {
    view.title = "The result of the update is unknown".to_string();
    view.body = unknown_result_words("update");
    view.commands = vec![CHECK_LOCK_IN_USE.to_string()];
    view.after_commands = AFTER_UNKNOWN_RESULT.to_string();
}

/// A notice's line goes at the end of the card's words: after the command rows, if words follow them.
fn add_line(view: &mut UpdateView, line: &str) {
    let words = if view.after_commands.is_empty() {
        &mut view.body
    } else {
        &mut view.after_commands
    };
    words.push('\n');
    words.push_str(line);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install_view::StageState;
    use crate::update_check::ListsNote;
    use tidewise_helper_protocol::Downgrade;
    use tidewise_helper_protocol::ErrorKind;
    use tidewise_helper_protocol::Phase as Stage;
    use tidewise_helper_protocol::{Details, Event, Progress};
    use tidewise_pacman::{
        HeldBlock, NotFresh, PackageRef, PacmanError, PendingUpdate, Role, UpdateLookup,
    };

    fn pkg(name: &str) -> PackageRef {
        PackageRef {
            repo: "extra".to_string(),
            name: name.to_string(),
        }
    }

    fn item(name: &str, old: Option<&str>) -> PlanItem {
        PlanItem {
            package: pkg(name),
            version: "2-1".to_string(),
            role: if old.is_some() {
                Role::Update
            } else {
                Role::Dependency
            },
            installed_version: old.map(str::to_string),
            download_size: 1_500_000,
            installed_size: 3_000_000,
            installed_size_text: "2.86 MiB".to_string(),
            current_size: old.map(|_| 1_000_000),
        }
    }

    fn mixed() -> UpdatePlan {
        UpdatePlan {
            asked: true,
            items: vec![item("zsh", Some("1-1")), item("libnew", None)],
            held_back: vec![PendingUpdate {
                name: "linux".to_string(),
                installed_version: "1-1".to_string(),
                new_version: "2-1".to_string(),
                ignored: true,
            }],
            ..UpdatePlan::default()
        }
    }

    fn after_check(lookup: UpdateLookup, note: Option<ListsNote>) -> UpdateModel {
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        model.checked(ticket.number, Ok((lookup, note)));
        model
    }

    fn reviewing(plan: UpdatePlan) -> UpdateModel {
        after_check(UpdateLookup::Plan(Box::new(plan)), None)
    }

    #[test]
    fn the_review_warns_before_the_password_and_the_running_card_can_show_details() {
        let mut model = reviewing(mixed());
        assert_eq!(
            update_view(&model).confirm_note,
            crate::job_view::CONFIRM_NOTE
        );
        let job = model.start_update().unwrap();
        assert_eq!(update_view(&model).confirm_note, "");
        assert!(!model.job_heard());
        let line = tidewise_helper_protocol::OutputLine::from_raw("checking keyring...");
        model.job_event(job.number, Event::Output(line));
        assert!(model.job_heard());
        model.toggle_details();
        let view = update_view(&model);
        assert!(view.panel.details_open);
        assert_eq!(view.panel.details, "checking keyring...");
        model.job_tick(7);
        assert_eq!(update_view(&model).panel.status, "Last activity now");
        model.job_tick(12);
        assert_eq!(update_view(&model).panel.status, "Last activity 5 s ago");
    }

    fn labels(view: &UpdateView) -> (Option<&str>, Option<&str>) {
        (
            view.primary.as_ref().map(|b| b.label.as_str()),
            view.secondary.as_ref().map(|b| b.label.as_str()),
        )
    }

    #[test]
    fn before_a_check_there_is_one_button() {
        let view = update_view(&UpdateModel::new());
        assert_eq!(view.kind, UpdateKind::Start);
        assert_eq!(view.title, "Update system");
        assert_eq!(labels(&view), (Some("Check for updates"), None));
    }

    #[test]
    fn checking_can_be_cancelled() {
        let mut model = UpdateModel::new();
        model.check();
        let view = update_view(&model);
        assert_eq!(view.kind, UpdateKind::Checking);
        assert_eq!(view.title, "Refreshing package lists…");
        assert_eq!(view.body, "Nothing on your system is changed.");
        assert_eq!(labels(&view), (None, Some("Cancel")));
        assert_eq!(view.focus, FocusTarget::Secondary);
    }

    #[test]
    fn the_review_lists_every_package_and_what_is_held() {
        let view = update_view(&reviewing(mixed()));
        assert_eq!(view.kind, UpdateKind::Review);
        assert_eq!(view.title, "Review the update");
        let rows: Vec<(&str, &str, &str)> = view
            .rows
            .iter()
            .map(|r| (r.name.as_str(), r.version.as_str(), r.why.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("zsh", "1-1 → 2-1", "Update, +2.0 MB on disk"),
                ("libnew", "2-1", "New, +3.0 MB on disk"),
            ]
        );
        assert_eq!(view.rows[0].size, "1.5 MB");
        let tiles: Vec<(&str, &str, &str)> = view
            .tiles
            .iter()
            .map(|t| (t.label.as_str(), t.number.as_str(), t.unit.as_str()))
            .collect();
        assert_eq!(
            tiles,
            [
                ("Packages", "2", ""),
                ("Download", "3.0", "MB"),
                ("Extra disk space", "5.0", "MB"),
            ]
        );
        assert_eq!(view.held_title, "Held back by your pacman.conf");
        assert_eq!(view.held_lines, ["linux 1-1 → 2-1, not updated."]);
        assert_eq!(
            view.held_warning,
            "A held package can stop other updates from working."
        );
        assert_eq!(
            view.notes,
            [
                "Nothing will be removed.",
                "Before updating, check Arch news for steps you must do by hand: archlinux.org/news",
            ]
        );
        assert_eq!(labels(&view), (Some("Update 2 packages"), Some("Cancel")));
        assert_eq!(view.hint, "Your desktop asks for your password once.");
        assert_eq!(view.focus, FocusTarget::List);
        assert_eq!(
            view.technical[0],
            "extra/zsh 2-1 · download 1500000 bytes · Installed Size : 2.86 MiB"
        );
        assert_eq!(view.technical.len(), 3);
    }

    #[test]
    fn a_review_with_older_or_changed_lists_says_so() {
        let note = ListsNote {
            why: NotFresh::Failed,
            age_days: Some(2),
        };
        let view = update_view(&after_check(
            UpdateLookup::Plan(Box::new(mixed())),
            Some(note),
        ));
        assert_eq!(
            view.notes.last().map(String::as_str),
            Some("Checked with the package lists updated 2 days ago. Couldn't get newer ones.")
        );

        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        let ended = model.job_ended(
            job.number,
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
        );
        model.checked(
            ended.check.unwrap().number,
            Ok((UpdateLookup::Plan(Box::new(mixed())), None)),
        );
        assert_eq!(
            update_view(&model).notes.first().map(String::as_str),
            Some("The package lists changed since you looked. Tidewise got the new list.")
        );
    }

    fn refused_with(kind: ErrorKind) -> UpdateView {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        model.job_ended(job.number, JobEnd::Finished(Outcome::Error(kind)));
        update_view(&model)
    }

    /// WBS 6.20.
    #[test]
    fn a_refused_downgrade_is_its_own_card_with_no_advice() {
        let view = refused_with(ErrorKind::DowngradeNotSupported(Downgrade {
            package: Details::from_raw("mesa"),
            installed: Details::from_raw("26-1"),
            new: Details::from_raw("25-1"),
        }));
        assert_eq!(view.kind, UpdateKind::Alert);
        assert_eq!(view.title, "This would install an older version of mesa");
        assert_eq!(
            view.body,
            "Your mesa 26-1 is newer than the repositories' 25-1, usually because it came from a testing repository \
             or was built by hand. Tidewise doesn't downgrade packages, so nothing was changed."
        );
        assert!(view.technical.is_empty());
    }

    /// Review R-01 of 6.20a, the human's words; the `DBPath` found goes under the technical details.
    #[test]
    fn a_moved_database_says_so_and_names_the_path_under_the_technical_details() {
        let view = refused_with(ErrorKind::UnsupportedDatabaseLocation(Details::from_raw(
            "DBPath = /srv/db",
        )));
        assert_eq!(
            view.body,
            "Tidewise only supports pacman's standard database location for now. Nothing was changed."
        );
        assert_eq!(view.technical, ["DBPath = /srv/db"]);
    }

    #[test]
    fn unrecognised_output_shows_pacmans_lines_under_the_technical_details() {
        let view = refused_with(ErrorKind::UnrecognisedOutput(Details::from_raw(
            "warning: new\nsecond line",
        )));
        assert_eq!(
            view.body,
            "Tidewise didn't recognise part of pacman's output, so it stopped. Nothing was changed."
        );
        assert_eq!(view.technical, ["warning: new", "second line"]);
    }

    #[test]
    fn up_to_date_still_shows_what_is_held() {
        let mut plan = mixed();
        plan.items.clear();
        let view = update_view(&reviewing(plan));
        assert_eq!(view.kind, UpdateKind::UpToDate);
        assert_eq!(view.title, "Your system is up to date");
        assert_eq!(view.held_lines.len(), 1);
        assert!(view.rows.is_empty());
        assert_eq!(labels(&view), (Some("Check again"), None));
    }

    #[test]
    fn a_replacement_card_names_the_replacement_under_the_details() {
        let mut plan = mixed();
        plan.replacements.push(tidewise_pacman::Replacement {
            new: pkg("new-pkg"),
            old: "old-pkg".to_string(),
        });
        let view = update_view(&reviewing(plan));
        assert_eq!(view.kind, UpdateKind::Blocked);
        assert_eq!(
            view.title,
            "This update includes a replacement Tidewise can't do yet"
        );
        assert_eq!(view.technical, ["extra/new-pkg replaces old-pkg"]);
        assert!(view.rows.is_empty());
        assert_eq!(labels(&view), (Some("Check again"), Some("Close")));
    }

    #[test]
    fn a_blocked_update_says_why_and_offers_no_update() {
        let view = update_view(&after_check(
            UpdateLookup::HeldBlock(HeldBlock {
                package: "a".to_string(),
                held: "b".to_string(),
            }),
            None,
        ));
        assert_eq!(view.kind, UpdateKind::Blocked);
        assert_eq!(view.title, "An update needs a package you've held back");
        assert!(view.body.starts_with("a needs a newer b"));
        assert!(view.advice.is_empty());
        assert_eq!(labels(&view), (Some("Check again"), Some("Close")));
    }

    #[test]
    fn a_failed_check_keeps_pacmans_words_under_the_details() {
        let mut model = UpdateModel::new();
        let ticket = model.check().unwrap();
        model.checked(
            ticket.number,
            Err(PacmanError::Failed {
                code: Some(1),
                stderr: "error: boom".to_string(),
            }),
        );
        let view = update_view(&model);
        assert_eq!(view.kind, UpdateKind::Alert);
        assert_eq!(view.title, "Tidewise couldn't check for updates");
        assert_eq!(view.technical, ["exit code 1: error: boom"]);
        assert_eq!(labels(&view), (Some("Check again"), Some("Close")));
    }

    #[test]
    fn progress_names_the_stage_and_offers_no_button() {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        let waiting = update_view(&model);
        assert_eq!(waiting.kind, UpdateKind::Progress);
        assert_eq!(waiting.title, "Waiting for your password");
        assert_eq!(labels(&waiting), (None, None));
        model.job_event(
            job.number,
            Event::Progress(Progress {
                phase: Stage::Installing,
                current: 1,
                total: 3,
            }),
        );
        let view = update_view(&model);
        assert_eq!(view.title, "Updating 1 of 3");
        assert_eq!(view.stages[3].label, "Updating");
        assert_eq!(view.stages[3].state, StageState::Now);
        assert_eq!(view.percent_text, "0 %");
        assert!(view.panel.keep_on);
        // T-17. Only "Keep Tidewise open" gave way to the amber note.
        assert_eq!(view.hint, "Updating can't be stopped halfway.");
    }

    #[test]
    fn a_closed_password_window_is_said_on_the_review() {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        model.job_ended(job.number, JobEnd::PromptClosed);
        assert_eq!(
            update_view(&model).primary_note,
            "The password prompt was closed. Nothing was changed."
        );
    }

    fn finished(names: &[&str], notices: &[Notice]) -> UpdateView {
        let plan = UpdatePlan {
            asked: true,
            items: names.iter().map(|n| item(n, Some("1-1"))).collect(),
            ..UpdatePlan::default()
        };
        let mut model = reviewing(plan);
        let job = model.start_update().unwrap();
        for notice in notices {
            model.job_event(job.number, Event::Notice(*notice));
        }
        model.job_ended(job.number, JobEnd::Finished(Outcome::Ok));
        update_view(&model)
    }

    #[test]
    fn the_done_card_adds_the_restart_line_only_after_a_core_part() {
        let kernel = finished(&["zsh", "linux"], &[]);
        assert_eq!(kernel.kind, UpdateKind::Done);
        assert_eq!(kernel.title, "Your system is up to date");
        assert_eq!(
            kernel.body,
            "A new kernel or core system part was installed. Restart when convenient."
        );
        assert!(!kernel.attention);
        let plain = finished(&["zsh"], &[]);
        assert_eq!(plain.body, "");
        assert_eq!(labels(&plain), (Some("Done"), None));
    }

    #[test]
    fn a_done_card_with_notices_warns_and_claims_no_more() {
        let view = finished(&["linux", "zsh"], &[Notice::PackagesNotInstalled(1)]);
        assert_eq!(view.title, "The update finished");
        assert!(view.attention);
        assert_eq!(
            view.body,
            "1 package from your list was not installed.\nA new kernel or core system part was installed. Restart \
             when convenient."
        );
    }

    fn ended(end: JobEnd) -> UpdateView {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        model.job_ended(job.number, end);
        update_view(&model)
    }

    #[test]
    fn a_failed_update_claims_only_what_is_known() {
        let refused = ended(JobEnd::Finished(Outcome::Error(
            ErrorKind::ProviderNotChosen,
        )));
        assert_eq!(refused.kind, UpdateKind::Alert);
        assert_eq!(refused.title, "Tidewise couldn't update your system");
        assert!(refused.body.ends_with("pacman will ask you which one."));
        let broke = ended(JobEnd::Finished(Outcome::Error(ErrorKind::PacmanFailed(
            Details::from_raw("error: x"),
        ))));
        assert_eq!(broke.title, "The update ended with an error");
        assert!(broke.body.ends_with("Check Apps to see what is installed."));
        assert_eq!(broke.technical, ["error: x"]);
        let unknown = ended(JobEnd::NoResult {
            exit: None,
            unreadable: 0,
            stderr: String::new(),
        });
        assert_eq!(unknown.title, "The result of the update is unknown");
        assert_unknown_update(&unknown);
        let missing = ended(JobEnd::HelperMissing);
        assert_eq!(
            missing.body,
            "Tidewise's helper is not installed, so Tidewise can't update your system. Reinstall Tidewise. Nothing \
             was changed."
        );
        assert_eq!(labels(&missing), (Some("Check again"), Some("Close")));
    }

    /// WBS 6.7b: the update card says the same two things as the install card.
    #[test]
    fn the_two_cards_of_a_127_are_the_same_on_the_update_screen() {
        let general = ended(JobEnd::NotAuthorised {
            stderr: "x".to_string(),
        });
        assert_eq!(general.title, "Tidewise couldn't update your system");
        assert_eq!(general.body, crate::failure_words::NOT_AUTHORISED);
        assert_eq!(general.technical, ["x"]);
        let no_agent = ended(JobEnd::NoPolkitAgent {
            stderr: "y".to_string(),
        });
        assert_eq!(no_agent.body, crate::failure_words::NO_POLKIT_AGENT);
        assert_eq!(no_agent.technical, ["y"]);
        let unprotected = ended(JobEnd::CouldNotProtectJob {
            stderr: "z".to_string(),
        });
        assert_eq!(unprotected.title, "Tidewise couldn't update your system");
        assert_eq!(unprotected.body, crate::failure_words::CANNOT_PROTECT_JOB);
        assert_eq!(unprotected.technical, ["z"]);
    }

    /// WBS 6.7b: the words around the command row, on the job's own card and on the reattach card.
    fn assert_unknown_update(view: &UpdateView) {
        assert!(
            view.body.ends_with(
                "Tidewise couldn't tell whether the update finished. Don't restart your computer yet: pacman may still \
                 be finishing, and stopping it halfway can leave a package half-written. Wait a few minutes. pacman \
                 has finished when this says the file does not exist:"
            ),
            "{}",
            view.body
        );
        assert_eq!(view.commands, ["sudo fuser /var/lib/pacman/db.lck"]);
        assert_eq!(
            view.after_commands,
            "If it prints numbers, wait longer. If it prints nothing, pacman was stopped before it finished: don't \
                 restart yet, and see the troubleshooting guide.\nCheck Apps to see what is installed.\nSee the \
                 troubleshooting guide: \
                 /usr/share/doc/tidewise/troubleshooting.md, or on Tidewise's GitHub page \
                 (github.com/Cyber-Programmer/tidewise)."
        );
    }

    fn ended_with(notices: &[Notice], kind: ErrorKind) -> UpdateView {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        for notice in notices {
            model.job_event(job.number, Event::Notice(*notice));
        }
        model.job_ended(job.number, JobEnd::Finished(Outcome::Error(kind)));
        update_view(&model)
    }

    /// WBS 6.22: the update met the helper's `DatabaseLocked` while pacman's `db.lck` was `age`.
    fn locked_with(age: LockAge) -> UpdateView {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        model.set_lock_age(age);
        model.job_ended(
            job.number,
            JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)),
        );
        update_view(&model)
    }

    #[test]
    fn a_locked_update_names_the_lock_by_its_age_and_shows_its_commands() {
        for age in [LockAge::Absent, LockAge::LeftBehind, LockAge::MaybeInUse] {
            let view = locked_with(age);
            let words = crate::failure_words::locked_words(age);
            assert_eq!(view.kind, UpdateKind::Alert, "{age:?}");
            assert_eq!(view.body, words.body, "{age:?}");
            assert_eq!(view.commands, words.commands, "{age:?}");
            assert_eq!(labels(&view), (Some("Check again"), Some("Close")));
        }
        // Only the two lock cards name commands; every other failure keeps its words.
        assert!(
            ended_with(&[], ErrorKind::SystemOutOfDate)
                .commands
                .is_empty()
        );
        assert!(
            locked_with(LockAge::LeftBehind)
                .body
                .contains("older than the last restart")
        );
    }

    const UNREACHABLE: &str =
        include_str!("../../../tests/fixtures/pacman/container/download-su-unresolvable.stderr");

    #[test]
    fn a_failed_download_says_so_with_pacmans_words_underneath() {
        let view = ended_with(
            &[Notice::PackagesNotInstalled(2)],
            ErrorKind::PacmanFailed(Details::from_raw(UNREACHABLE)),
        );
        assert_eq!(view.title, "Tidewise couldn't update your system");
        // The real run of an update comes after the refreshed lists were moved in: "No package", not "Nothing" (6.7a).
        assert_eq!(
            view.body,
            "Tidewise couldn't download the packages. Your connection may be slow or a mirror may be down. No \
             package was changed."
        );
        assert_eq!(view.technical, UNREACHABLE.lines().collect::<Vec<_>>());
    }

    /// WBS 6.7a: pacman's measured failures and the helper's own stops have their own words on the update card. The
    /// lists may have moved in by then, so it says "No package", never "Nothing".
    #[test]
    fn a_measured_failure_and_a_helper_stop_get_their_own_words_on_the_update_card() {
        use tidewise_helper_protocol::StopReason;
        let conflict = include_str!(
            "../../../tests/fixtures/pacman-failure/update-conflict-owned.real.stderr"
        );
        let view = ended_with(&[], ErrorKind::PacmanFailed(Details::from_raw(conflict)));
        assert_eq!(view.title, "Tidewise couldn't update your system");
        assert_eq!(
            view.body,
            "A file this package wants to install is already on your computer. Tidewise doesn't overwrite files. No package was changed. The technical details name the file and the package that owns it, if any."
        );
        assert_eq!(view.technical, conflict.lines().collect::<Vec<_>>());
        assert!(view.commands.is_empty());

        let key = include_str!(
            "../../../tests/fixtures/pacman-failure/signature-unknown-key.real.stderr"
        );
        let keyring = ended_with(&[], ErrorKind::PacmanFailed(Details::from_raw(key)));
        assert!(keyring.body.ends_with(
            "No package was changed. Run this in a terminal, then try again in Tidewise:"
        ));
        assert_eq!(
            keyring.commands,
            ["sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su"]
        );

        let bug = ended_with(&[], ErrorKind::HelperStopped(StopReason::DryRunUnreadable));
        assert_eq!(bug.title, "Tidewise couldn't update your system");
        assert_eq!(
            bug.body,
            "This looks like a problem in Tidewise. No package was changed. Please report it.\n\
             Report problems at github.com/Cyber-Programmer/tidewise/issues"
        );
        assert_eq!(
            bug.technical,
            ["Helper code: dry_run_unreadable \u{2014} pacman's dry run could not be read."]
        );

        let disk = include_str!("../../../tests/fixtures/pacman-failure/disk-after.real.stderr");
        let half = ended_with(&[], ErrorKind::PacmanFailed(Details::from_raw(disk)));
        assert!(half.body.contains("Don't restart your computer yet"));
        assert!(half.body.contains("(sudo pacman -S <name>)"));
        assert!(!half.body.contains("No package"), "{}", half.body);

        let mismatch = ended_with(&[], ErrorKind::VersionMismatch);
        assert_eq!(
            mismatch.body,
            "Tidewise was updated while it was open. Close it and open it again. Nothing was changed."
        );
    }

    /// Review 6.7a R-04, on the update card.
    #[test]
    fn a_failure_with_proven_words_still_says_the_journal_entry_was_not_written() {
        let text = include_str!(
            "../../../tests/fixtures/pacman-failure/update-conflict-owned.real.stderr"
        );
        let view = ended_with(
            &[Notice::AuditEntryNotWritten],
            ErrorKind::PacmanFailed(Details::from_raw(text)),
        );
        assert!(
            view.body.ends_with(
                "\nThe helper could not write its entry in the system journal. The package manager's own log still \
                 records every change."
            ),
            "{}",
            view.body
        );
        assert_eq!(view.body.matches('\n').count(), 1, "{}", view.body);
    }

    #[test]
    fn a_failure_that_installed_nothing_says_nothing_was_installed() {
        let view = ended_with(
            &[Notice::PackagesNotInstalled(2)],
            ErrorKind::PacmanFailed(Details::from_raw("error: x")),
        );
        assert!(
            view.body.ends_with("\nNothing was installed."),
            "{}",
            view.body
        );
    }

    #[test]
    fn a_done_card_that_installed_nothing_says_so_and_asks_for_no_restart() {
        let view = finished(&["linux", "zsh"], &[Notice::PackagesNotInstalled(2)]);
        assert_eq!(view.title, "The update finished");
        assert_eq!(view.body, "Nothing was installed.");
    }

    #[test]
    fn a_held_lock_says_another_update_is_still_running() {
        let view = ended_with(&[], ErrorKind::DatabaseLocked);
        assert_eq!(
            view.body,
            "Another update is still running (maybe one Tidewise started earlier). Wait for it to finish, then check \
             again."
        );
    }

    #[test]
    fn only_a_counted_install_step_has_a_percentage() {
        let mut model = reviewing(mixed());
        let job = model.start_update().unwrap();
        assert!(
            !update_view(&model).indeterminate,
            "waiting for the password"
        );
        let mut at = |phase, current| {
            model.job_event(
                job.number,
                Event::Progress(Progress {
                    phase,
                    current,
                    total: 3,
                }),
            );
            let view = update_view(&model);
            (view.title, view.percent_text, view.indeterminate)
        };
        let moving = |title: &str| (title.to_string(), String::new(), true);
        assert_eq!(at(Stage::Checking, 0), moving("Checking the list again"));
        assert_eq!(at(Stage::Downloading, 0), moving("Downloading packages"));
        assert_eq!(at(Stage::Downloading, 2), moving("Downloading packages"));
        assert_eq!(at(Stage::Installing, 0), moving("Updating packages"));
        assert_eq!(
            at(Stage::Installing, 1),
            ("Updating 1 of 3".to_string(), "0 %".to_string(), false)
        );
        assert_eq!(at(Stage::Hooks, 0), moving("Finishing (pacman hooks)"));
    }

    #[test]
    fn a_review_pacman_was_not_asked_about_says_so() {
        let mut plan = mixed();
        plan.asked = false;
        let view = update_view(&after_check(UpdateLookup::Plan(Box::new(plan)), None));
        assert!(
            view.notes.iter().any(|note| note == NOT_ASKED),
            "{:?}",
            view.notes
        );
    }

    #[test]
    fn pacmans_question_blocks_the_update_with_its_candidates_in_the_details() {
        let question = tidewise_pacman::ProviderQuestion {
            dependency: "libjack.so=0-64".to_string(),
            candidates: ["jack2", "pipewire-jack"]
                .map(|name| PackageRef {
                    repo: "extra".to_string(),
                    name: name.to_string(),
                })
                .to_vec(),
        };
        let view = update_view(&after_check(UpdateLookup::Asks(vec![question]), None));
        assert_eq!(view.kind, UpdateKind::Blocked);
        assert!(
            view.body
                .starts_with("One of the updates now needs a library,"),
            "{}",
            view.body
        );
        assert_eq!(
            view.technical,
            ["libjack.so=0-64: extra/jack2, extra/pipewire-jack"]
        );
    }

    #[test]
    fn a_moved_database_is_said_before_the_password() {
        let view = update_view(&after_check(
            UpdateLookup::Blocked(tidewise_pacman::Blocker::DatabaseMoved {
                path: "/srv/db".to_string(),
            }),
            None,
        ));
        assert_eq!(view.kind, UpdateKind::Blocked);
        assert_eq!(view.title, "Your package database has been moved");
        assert_eq!(view.technical, ["DBPath = /srv/db"]);
    }

    mod reattached {
        use super::*;
        use crate::job_view::KEEP_ON;
        use crate::reattach::Press;
        use crate::reattach::{Answer, Busy, Reattached, next};
        use crate::reattach_view::{
            busy_words, finished_body, finished_title, local_time, ran_while_closed, still_running,
        };
        use tidewise_helper_protocol::{
            Action, Details, ErrorKind, InstalledItem, JobStatus, Remove, parse_status,
        };

        fn status() -> JobStatus {
            let text = include_str!("../../../tests/fixtures/helper-status/running.json");
            parse_status(text.as_bytes()).unwrap()
        }

        fn ended(outcome: Option<Outcome>) -> JobStatus {
            let mut status = status();
            status.finished_at = outcome.is_some().then_some(status.started_at + 1_140);
            status.outcome = outcome;
            status
        }

        fn shown(card: Reattached) -> UpdateView {
            let mut model = UpdateModel::new();
            assert!(model.show_reattached(card));
            update_view(&model)
        }

        fn after(current: Option<Reattached>, answer: Answer) -> Reattached {
            next(current, answer, "0").now.unwrap()
        }

        fn found_over(status: &JobStatus) -> Reattached {
            let boxed = Box::new(status.clone());
            let answer = if status.outcome.is_some() {
                Answer::Ended(boxed)
            } else {
                Answer::Unknown(boxed)
            };
            after(None, answer)
        }

        fn labels(view: &UpdateView) -> (Option<&str>, Option<&str>) {
            fn label(button: &Option<ButtonView>) -> Option<&str> {
                button.as_ref().map(|b| b.label.as_str())
            }
            (label(&view.primary), label(&view.secondary))
        }

        #[test]
        fn a_watched_job_is_the_running_card_under_a_status_line_and_has_no_button() {
            let status = status();
            let view = shown(after(None, Answer::Watch(Box::new(status.clone()))));
            assert_eq!(view.kind, UpdateKind::Progress);
            assert_eq!(
                view.status_line,
                still_running(&status.action, &local_time(status.started_at))
            );
            assert_eq!(view.title, "Updating 2 of 2");
            assert!(view.panel.keep_on, "{KEEP_ON}");
            assert_eq!(labels(&view), (None, None));
        }

        #[test]
        fn a_job_that_ended_while_closed_says_when_and_offers_its_lines() {
            let status = ended(Some(Outcome::Ok));
            let started = local_time(status.started_at);
            let when = local_time(status.finished_at.unwrap());
            let mut card = found_over(&status);
            let view = shown(card.clone());
            assert_eq!(view.kind, UpdateKind::Done);
            assert_eq!(view.title, finished_title(&status.action, &started));
            assert_eq!(view.body, finished_body(&status.action, &when));
            assert_eq!(labels(&view), (Some("OK"), None));
            assert_eq!(view.status_line, "");
            assert!(view.panel.offer_details && !view.panel.details_open);
            assert_eq!(view.panel.details, "");
            card.toggle_details();
            let view = shown(card);
            assert!(view.panel.details_open);
            assert_eq!(view.panel.details, "upgrading glibc...\nupgrading zsh...");
        }

        #[test]
        fn a_new_kernel_found_installed_asks_for_a_restart() {
            let mut status = ended(Some(Outcome::Ok));
            let Action::UpdateSystem(update) = &mut status.action else {
                panic!("an update");
            };
            update.transaction[0].name = "linux".to_string();
            let view = shown(found_over(&status));
            assert!(view.body.ends_with(RESTART_LINE), "{}", view.body);
        }

        #[test]
        fn a_missing_package_is_not_counted_as_updated() {
            let mut status = ended(Some(Outcome::Ok));
            status.notices = vec![Notice::PackagesNotInstalled(1)];
            let view = shown(found_over(&status));
            let when = local_time(status.finished_at.unwrap());
            assert_eq!(
                view.body,
                format!(
                    "{}\n{}",
                    ran_while_closed(&status.action, &local_time(status.started_at), Some(&when)),
                    notice_line(&Notice::PackagesNotInstalled(1), 2)
                )
            );
            assert!(view.attention);
        }

        #[test]
        fn a_failed_or_unknown_job_found_over_says_it_ran_while_closed() {
            let failed = ended(Some(Outcome::Error(ErrorKind::SystemOutOfDate)));
            let when = local_time(failed.finished_at.unwrap());
            let view = shown(found_over(&failed));
            assert_eq!(view.kind, UpdateKind::Alert);
            assert_eq!(view.title, "Tidewise couldn't update your system");
            assert!(view.body.starts_with(&ran_while_closed(
                &failed.action,
                &local_time(failed.started_at),
                Some(&when)
            )));
            assert!(view.body.contains(ErrorKind::SystemOutOfDate.plain_text()));
            assert_eq!(labels(&view), (Some("OK"), None));
            assert!(view.panel.offer_details);

            let unknown = ended(None);
            let view = shown(found_over(&unknown));
            assert_eq!(view.title, "The result of the update is unknown");
            assert!(view.body.starts_with(&ran_while_closed(
                &unknown.action,
                &local_time(unknown.started_at),
                None
            )));
            super::assert_unknown_update(&view);
            assert_eq!(labels(&view), (Some("OK"), None));
        }

        #[test]
        fn a_job_watched_to_its_end_has_the_usual_cards() {
            let watching = after(None, Answer::Watch(Box::new(status())));
            let done = after(
                Some(watching.clone()),
                Answer::Ended(Box::new(ended(Some(Outcome::Ok)))),
            );
            let view = shown(done);
            assert_eq!(view.title, UP_TO_DATE);
            assert_eq!(labels(&view), (Some("Done"), None));
            assert!(!view.panel.offer_details);
            let unknown = after(Some(watching), Answer::Unknown(Box::new(ended(None))));
            let view = shown(unknown);
            assert_eq!(view.title, "The result of the update is unknown");
            super::assert_unknown_update(&view);
            assert!(!view.body.contains("closed"));
            assert_eq!(labels(&view), (Some("Check again"), Some("Close")));
        }

        // ---- a removal job (review 7.4 R-01): a neutral card with the protocol's words, never an update's --------

        fn removal(outcome: Option<Outcome>, notices: Vec<Notice>) -> JobStatus {
            let mut status = ended(outcome);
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
            status
        }

        /// No word of the update card, anywhere on it.
        fn assert_neutral(view: &UpdateView) {
            let all = format!(
                "{}\n{}\n{}\n{}\n{}",
                view.status_line, view.title, view.body, view.hint, view.after_commands
            );
            for word in [
                "update",
                "Update",
                "up to date",
                "Updating",
                "updated",
                "Some changes",
            ] {
                assert!(!all.contains(word), "{word:?} in {all:?}");
            }
        }

        fn when_closed(status: &JobStatus) -> String {
            ran_while_closed(
                &status.action,
                &local_time(status.started_at),
                status.finished_at.map(local_time).as_deref(),
            )
        }

        #[test]
        fn a_running_removal_is_a_neutral_card() {
            let mut status = status();
            status.action = removal(None, Vec::new()).action;
            let view = shown(after(None, Answer::Watch(Box::new(status.clone()))));
            assert_eq!(view.kind, UpdateKind::Progress);
            assert_eq!(view.title, "A Tidewise job is running");
            assert_eq!(
                view.status_line,
                still_running(&status.action, &local_time(status.started_at))
            );
            assert_eq!(view.hint, "It can't be stopped halfway.");
            assert!(view.indeterminate && view.stages.is_empty());
            assert!(view.panel.keep_on);
            assert_eq!(labels(&view), (None, None));
            assert_neutral(&view);
        }

        #[test]
        fn a_removal_that_ended_while_closed_says_the_outcome_and_the_notices() {
            let notices = vec![Notice::RemovalIncomplete(2), Notice::RemovedNotListed(1)];
            let status = removal(Some(Outcome::Ok), notices.clone());
            let card = found_over(&status);
            assert_eq!(card.press(), Press::Close);
            let view = shown(card);
            assert_eq!(view.title, "A Tidewise job finished");
            assert_eq!(
                view.body,
                format!(
                    "{}\nIt finished without an error.\n{}\n{}",
                    when_closed(&status),
                    notices[0].plain_text(),
                    notices[1].plain_text()
                )
            );
            assert_eq!(view.kind, UpdateKind::Done);
            assert!(view.attention);
            assert_eq!(labels(&view), (Some("OK"), None));
            assert!(view.panel.offer_details);
            assert_neutral(&view);
        }

        #[test]
        fn a_removal_watched_to_a_clean_end_says_only_that_it_finished() {
            let mut running = status();
            running.action = removal(None, Vec::new()).action;
            let watching = after(None, Answer::Watch(Box::new(running)));
            let status = removal(Some(Outcome::Ok), Vec::new());
            let card = after(Some(watching), Answer::Ended(Box::new(status)));
            let view = shown(card);
            assert_eq!(view.title, "A Tidewise job finished");
            assert_eq!(view.body, "It finished without an error.");
            assert!(!view.attention);
            assert_eq!(labels(&view), (Some("OK"), None));
            assert_neutral(&view);
        }

        /// A failed job that was watched usually offers a new update check; a removal only closes.
        #[test]
        fn a_failed_removal_says_the_protocols_words_and_only_closes() {
            let mut running = status();
            running.action = removal(None, Vec::new()).action;
            let watching = after(None, Answer::Watch(Box::new(running)));
            let kind = ErrorKind::PacmanFailed(Details::from_raw("error: no space left"));
            let status = removal(Some(Outcome::Error(kind.clone())), Vec::new());
            let card = after(Some(watching), Answer::Ended(Box::new(status)));
            assert_eq!(card.press(), Press::Close);
            let view = shown(card);
            assert_eq!(view.kind, UpdateKind::Alert);
            assert_eq!(view.title, "A Tidewise job finished");
            assert_eq!(view.body, kind.plain_text());
            assert_eq!(view.technical, vec!["error: no space left".to_string()]);
            assert_eq!(labels(&view), (Some("OK"), None));
            assert_neutral(&view);
        }

        #[test]
        fn a_removal_with_no_result_claims_nothing() {
            let status = removal(None, Vec::new());
            let view = shown(found_over(&status));
            assert_eq!(view.title, "The result of a Tidewise job is unknown");
            assert_eq!(
                view.body,
                format!("{}\n{}", when_closed(&status), unknown_result_words("job"))
            );
            assert_eq!(view.commands, vec![CHECK_LOCK_IN_USE.to_string()]);
            assert_eq!(view.after_commands, AFTER_UNKNOWN_RESULT);
            assert_eq!(labels(&view), (Some("OK"), None));
            assert_neutral(&view);
        }

        /// WBS 6.22: card 7a, with its two commands.
        #[test]
        fn a_lock_left_behind_card_names_its_commands() {
            let view = shown(after(None, Answer::LockLeftBehind));
            let words = busy_words(Busy::LockLeftBehind);
            assert_eq!(view.kind, UpdateKind::Alert);
            assert_eq!(
                (view.title.as_str(), view.body.as_str()),
                (words.title, words.body)
            );
            assert_eq!(view.commands, words.commands);
            assert_eq!(view.commands.len(), 2);
            assert_eq!(labels(&view), (Some("Check again"), None));
            // Card 7b names them too; the cards that never touch pacman's lock do not.
            assert_eq!(
                shown(after(None, Answer::OtherProgram)).commands,
                busy_words(Busy::OtherProgram).commands
            );
            assert!(shown(after(None, Answer::OtherUser)).commands.is_empty());
        }

        #[test]
        fn the_busy_cards_offer_only_check_again() {
            for (answer, busy) in [
                (Answer::OtherProgram, Busy::OtherProgram),
                (Answer::OtherUser, Busy::OtherUser),
                (Answer::HeldWithoutStatus, Busy::HeldWithoutStatus),
                (
                    Answer::StoppedReporting(Box::new(Action::UpdateSystem(
                        tidewise_helper_protocol::UpdateSystem {
                            transaction: Vec::new(),
                        },
                    ))),
                    Busy::StoppedReporting,
                ),
            ] {
                let view = shown(after(None, answer));
                let words = busy_words(busy);
                assert_eq!(view.kind, UpdateKind::Alert);
                assert_eq!(
                    (view.title.as_str(), view.body.as_str()),
                    (words.title, words.body)
                );
                assert_eq!(labels(&view), (Some("Check again"), None));
                assert!(view.technical.is_empty() && !view.panel.offer_details);
            }
            let view = shown(after(None, Answer::Starting));
            assert_eq!(view.kind, UpdateKind::Checking);
            assert_eq!(view.title, "Tidewise is starting a job");
            assert_eq!(labels(&view), (None, None));
        }
    }
}
