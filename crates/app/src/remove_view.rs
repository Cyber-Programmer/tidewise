//! The words and values of every removal card (WBS 7.2 to 7.4, 7.7, decision 0021). One card shape for all of them:
//! the review, the refusals and the results. No Slint types, no pacman calls.

use std::collections::HashMap;

use crate::failure_words::{
    AFTER_UNKNOWN_RESULT, CANNOT_PROTECT_JOB, CHECK_LOCK_IN_USE, NO_POLKIT_AGENT, NOT_AUTHORISED,
    REPORT, Screen, Title, failure_words, notice_line, unknown_result_words,
};
use crate::helper_run::JobEnd;
use crate::job::JobFailure;
use crate::job_view::{CHECK_SKIPPED_LINE, CHECK_SKIPPED_TITLE};
use crate::reattach::{LockAge, Over};
use crate::reattach_view::{local_time, ran_while_closed};
use crate::size_text::format_size;
use tidewise_helper_protocol::{
    Action, ErrorKind, Notice, Outcome, ProtectedKind, ProtectedPackage, StopReason,
};
use tidewise_pacman::{
    Need, Protected, ProtectedFamily, ProtectedInstall, RemovalCheck, RemovalError, RemovalItem,
    RemovalPlan, is_firmware,
};

/// Where the removal was started: from a package's details, or from the "Not needed" list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Origin {
    #[default]
    Package,
    Orphans,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub name: String,
    pub version: String,
    /// "about 84.2 MB", or empty when the size is not known.
    pub size: String,
    /// "used by vlc", or empty.
    pub chip: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionView {
    pub heading: String,
    pub rows: Vec<RowView>,
}

/// What the main button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primary {
    /// Red: send the removal to the helper.
    Uninstall,
    /// Teal: read the installed list again.
    Refresh,
    /// Teal: leave the card.
    BackToApps,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CardView {
    pub title: String,
    /// Paragraphs above everything else.
    pub body: Vec<String>,
    /// Amber notes.
    pub notes: Vec<String>,
    pub sections: Vec<SectionView>,
    /// Under the sections.
    pub after: String,
    /// The heading of `list`, or empty.
    pub list_heading: String,
    /// Plain names; the screen shows the first three and then the button `show_all`.
    pub list: Vec<String>,
    /// "Show all 7", or empty when the whole list shows.
    pub show_all: String,
    /// The sentence above the Copy rows.
    pub command_intro: String,
    pub commands: Vec<String>,
    pub technical: Vec<String>,
    pub primary: Option<(Primary, String)>,
    /// "Back", or empty.
    pub secondary: String,
    /// Under the buttons.
    pub footnote: String,
}

/// How many names a list shows before "Show all N".
pub const LIST_SHOWN: usize = 3;
/// How many optional-use notes the review shows before "and N more".
const NOTES_SHOWN: usize = 3;

/// The review of a removal that can go ahead. `sizes`: installed bytes by name, as Apps already has them.
pub fn review_card(plan: &RemovalPlan, origin: Origin, sizes: &HashMap<String, u64>) -> CardView {
    let count = plan.items.len();
    let picked: Vec<&RemovalItem> = plan.items.iter().filter(|item| item.picked).collect();
    let name = picked.first().map_or("", |item| item.name.as_str());
    let title = match origin {
        Origin::Package => format!("Uninstall {name}?"),
        Origin::Orphans if count == 1 => "Remove 1 package that isn't needed?".to_string(),
        Origin::Orphans => format!("Remove {count} packages that aren't needed?"),
    };
    let mut first = format!("{} will be removed.", packages(count));
    if let Some(total) = total_size(plan, sizes) {
        first.push_str(&format!(" This frees about {}.", format_size(total)));
    }
    let row = |item: &RemovalItem| RowView {
        name: item.name.clone(),
        version: item.version.clone(),
        size: sizes
            .get(&item.name)
            .map(|size| format!("about {}", format_size(*size)))
            .unwrap_or_default(),
        chip: match item.optional_for.as_slice() {
            [] => String::new(),
            [only] => format!("used by {only}"),
            [first, more @ ..] => format!("used by {first} and {} more", more.len()),
        },
    };
    let section = |heading: &str, is_picked: bool| SectionView {
        heading: heading.to_string(),
        rows: plan
            .items
            .iter()
            .filter(|item| item.picked == is_picked)
            .map(row)
            .collect(),
    };
    let sections = [
        section("You chose", true),
        section("Also removed: nothing else needs them", false),
    ]
    .into_iter()
    .filter(|section| !section.rows.is_empty())
    .collect();
    let all_notes: Vec<String> = plan.items.iter().filter_map(optional_note).collect();
    let mut notes: Vec<String> = all_notes.iter().take(NOTES_SHOWN).cloned().collect();
    let more = all_notes.len().saturating_sub(NOTES_SHOWN);
    if more > 0 {
        notes.push(format!("and {more} more"));
    }
    let targets: Vec<&str> = picked.iter().map(|item| item.name.as_str()).collect();
    let mut technical = vec![format!("pacman -Rs {}", targets.join(" "))];
    technical.extend(
        plan.items
            .iter()
            .map(|item| format!("{} {}", item.name, item.version)),
    );
    if more > 0 {
        technical.extend(all_notes);
    }
    let (button, footnote) = match plan.items.as_slice() {
        [only] => (
            format!("Uninstall {}", only.name),
            "Next: one password prompt.".to_string(),
        ),
        _ => (
            format!("Uninstall {count} packages"),
            format!("Next: one password prompt for all {count}."),
        ),
    };
    CardView {
        title,
        body: vec![first],
        notes,
        sections,
        after: "Settings files you changed are kept, with .pacsave added to their names."
            .to_string(),
        technical,
        primary: Some((Primary::Uninstall, button)),
        secondary: BACK.to_string(),
        footnote,
        ..CardView::default()
    }
}

/// The installed size of everything on the list; `None` if one size is not known, so that no total is too small.
fn total_size(plan: &RemovalPlan, sizes: &HashMap<String, u64>) -> Option<u64> {
    plan.items.iter().try_fold(0_u64, |total, item| {
        Some(total.saturating_add(*sizes.get(&item.name)?))
    })
}

fn optional_note(item: &RemovalItem) -> Option<String> {
    let (users, uses) = match item.optional_for.as_slice() {
        [] => return None,
        [only] => (only.clone(), "uses"),
        users => (joined(users), "use"),
    };
    let name = &item.name;
    Some(if item.picked {
        format!(
            "{users} {uses} {name} for some features. They stop working until you install it again."
        )
    } else {
        format!(
            "{name} goes too. {users} {uses} it for some features, which stop working until you install {name} again."
        )
    })
}

/// The card for a dry run that did not give a list. `targets` is what was asked for; `protection` says which of the
/// found packages runs the sign-in screen. `None` for `Listed`.
pub fn refusal_card(
    check: &RemovalCheck,
    targets: &[String],
    origin: Origin,
    protection: &[ProtectedInstall],
) -> Option<CardView> {
    let card = match check {
        RemovalCheck::Listed(_) => return None,
        RemovalCheck::NotInstalled(names) => gone_card(names),
        RemovalCheck::GroupName(names) => group_card(names),
        RemovalCheck::Needed(needs) => needed_card(needs),
        RemovalCheck::Held => held_card(targets, origin),
        RemovalCheck::Protected(found) => {
            // A protected target is the reason even when `-s` also pulls a protected package in.
            match found.iter().find(|p| targets.contains(&p.name)) {
                Some(target) => target_card(target, protection),
                None => pulled_in_card(found, targets, origin, protection),
            }
        }
    };
    Some(card)
}

fn refused(title: String, body: String) -> CardView {
    CardView {
        title,
        body: vec![body],
        secondary: BACK.to_string(),
        ..CardView::default()
    }
}

fn gone_card(names: &[String]) -> CardView {
    let (title, list) = match names {
        [only] => (format!("{only} isn't installed any more"), Vec::new()),
        _ => (
            format!(
                "{} of the packages you chose aren't installed any more",
                names.len()
            ),
            names.to_vec(),
        ),
    };
    CardView {
        list,
        primary: Some((Primary::Refresh, "Refresh Apps".to_string())),
        ..refused(
            title,
            "It was removed after Apps read the list, perhaps in a terminal. Nothing was changed."
                .to_string(),
        )
    }
}

fn group_card(names: &[String]) -> CardView {
    let title = match names {
        [only] => format!("{only} is also the name of a group"),
        _ => format!(
            "{} of the packages you chose are also names of groups",
            names.len()
        ),
    };
    CardView {
        commands: names.iter().map(|name| format!("sudo pacman -Rs {name}")).collect(),
        ..refused(
            title,
            "Tidewise can't be sure pacman would remove only the package, so it won't. Nothing was changed. You can \
             remove it in a terminal:"
                .to_string(),
        )
    }
}

fn needed_card(needs: &[Need]) -> CardView {
    let mut targets: Vec<String> = Vec::new();
    let mut dependents: Vec<String> = Vec::new();
    for need in needs {
        if !targets.contains(&need.target) {
            targets.push(need.target.clone());
        }
        if !dependents.contains(&need.required_by) {
            dependents.push(need.required_by.clone());
        }
    }
    let title = match targets.as_slice() {
        [only] => format!("{only} can't be uninstalled on its own"),
        several => format!("{} can't be uninstalled on their own", joined(several)),
    };
    let show_all = if dependents.len() > LIST_SHOWN {
        format!("Show all {}", dependents.len())
    } else {
        String::new()
    };
    CardView {
        list_heading: "Needed by".to_string(),
        list: dependents,
        show_all,
        technical: needs.iter().map(|need| need.line.clone()).collect(),
        ..refused(
            title,
            "Other installed packages need it, and removing it would break them, so Tidewise won't. Nothing was \
             changed. If you don't need them, uninstall them first."
                .to_string(),
        )
    }
}

/// What "removing this would also remove ..." starts with.
fn would_remove(targets: &[String], origin: Origin) -> String {
    match (origin, targets) {
        (Origin::Package, [name, ..]) => format!("Uninstalling {name} would also remove"),
        _ => "Removing the packages you ticked would also remove".to_string(),
    }
}

fn held_card(targets: &[String], origin: Origin) -> CardView {
    refused(
        format!(
            "{} a package kept by HoldPkg",
            would_remove(targets, origin)
        ),
        "Tidewise never removes those. Nothing was changed.".to_string(),
    )
}

fn is_sign_in(name: &str, protection: &[ProtectedInstall]) -> bool {
    protection
        .iter()
        .any(|p| p.name == name && p.sign_in_screen)
}

/// Known to be protected, and known not to be the sign-in screen: only then is a command to remove a desktop shown.
fn is_spare_desktop(name: &str, protection: &[ProtectedInstall]) -> bool {
    protection
        .iter()
        .any(|p| p.name == name && !p.sign_in_screen)
}

fn target_card(target: &Protected, protection: &[ProtectedInstall]) -> CardView {
    let name = target.name.as_str();
    let sign_in = is_sign_in(name, protection);
    if target.family == ProtectedFamily::Desktop && !sign_in {
        let mut card = refused(
            format!("{name} is a desktop, so Tidewise keeps it"),
            "Tidewise keeps every desktop it knows, even one you don't use, because removing the one you sign in to \
             would leave you without a desktop. Nothing was changed."
                .to_string(),
        );
        if is_spare_desktop(name, protection) {
            card.command_intro =
                "If you're sure you don't use it, you can remove it in a terminal:".to_string();
            card.commands = vec![format!("sudo pacman -Rs {name}")];
        }
        return card;
    }
    let phrase = family_phrase(target.family, name, sign_in);
    // "pipewire is your sound" would not read as English.
    let is = match target.family {
        ProtectedFamily::Audio | ProtectedFamily::Network => format!("part of {phrase}"),
        _ => phrase.to_string(),
    };
    refused(
        format!("{name} is {is}, so Tidewise keeps it"),
        format!(
            "Tidewise never removes {phrase}: a mistake there can stop your computer from starting or connecting. \
             Nothing was changed."
        ),
    )
}

fn pulled_in_card(
    found: &[Protected],
    targets: &[String],
    origin: Origin,
    protection: &[ProtectedInstall],
) -> CardView {
    let phrase = |p: &Protected| family_phrase(p.family, &p.name, is_sign_in(&p.name, protection));
    let commands: Vec<String> = found
        .iter()
        .map(|p| format!("sudo pacman -D --asexplicit {}", p.name))
        .collect();
    let target = targets.first().map_or("", String::as_str);
    let (title, body, command_intro) = match (found, origin) {
        ([one], Origin::Package) => (
            format!("{} {}", would_remove(targets, origin), phrase(one)),
            format!(
                "It was the only package that needed {}, so pacman would remove it too. Tidewise never removes {}. \
                 Nothing was changed.",
                one.name,
                phrase(one)
            ),
            format!(
                "To keep {} and still uninstall {target}, mark it as installed by you in a terminal, then try again:",
                one.name
            ),
        ),
        ([one], Origin::Orphans) => (
            format!("{} {}", would_remove(targets, origin), one.name),
            format!(
                "One of them was the only package that needed it, so pacman would remove it too. Tidewise keeps {}. \
                 Nothing was changed.",
                phrase(one)
            ),
            format!(
                "Untick the package that uses it, or mark {} as installed by you in a terminal:",
                one.name
            ),
        ),
        _ => {
            let named: Vec<String> = found
                .iter()
                .map(|p| format!("{} ({})", p.name, phrase(p)))
                .collect();
            (
                format!("{} protected packages", would_remove(targets, origin)),
                format!(
                    "pacman would remove {} too, because nothing else needs them. Tidewise never removes those. \
                     Nothing was changed.",
                    joined(&named)
                ),
                "To keep them, mark them as installed by you in a terminal, then try again:"
                    .to_string(),
            )
        }
    };
    CardView {
        command_intro,
        commands,
        ..refused(title, body)
    }
}

/// The card after pacman reported success. `plan` is what was confirmed; `notices` are the helper's.
pub fn done_card(
    plan: &RemovalPlan,
    targets: &[String],
    sizes: &HashMap<String, u64>,
    notices: &[Notice],
) -> CardView {
    let back = |title: String, body: Vec<String>| CardView {
        title,
        body,
        primary: Some((Primary::BackToApps, "Back to Apps".to_string())),
        ..CardView::default()
    };
    if notices.contains(&Notice::RemovalCheckSkipped) {
        return CardView {
            notes: vec![CHECK_SKIPPED.to_string()],
            ..back(
                CHECK_SKIPPED_TITLE.to_string(),
                vec![CHECK_SKIPPED_LINE.to_string()],
            )
        };
    }
    let subject = match targets {
        [only] => format!("{only} is"),
        _ => format!("{} packages are", targets.len()),
    };
    let missing = notices.iter().find_map(|notice| match notice {
        Notice::RemovalIncomplete(count) => Some(*count),
        _ => None,
    });
    let extra = notices.iter().find_map(|notice| match notice {
        Notice::RemovedNotListed(count) => Some(*count),
        _ => None,
    });
    if missing.is_some() || extra.is_some() {
        let mut body = Vec::new();
        if let Some(count) = missing {
            let still = if count == 1 {
                "1 package from your list is".to_string()
            } else {
                format!("{count} packages from your list are")
            };
            body.push(format!(
                "{still} still installed. pacman reported success, so something put them back or kept them. Apps \
                 shows what is installed now."
            ));
        }
        let mut technical = Vec::new();
        if let Some(count) = extra {
            let were = if count == 1 {
                "1 package that wasn't on your list was".to_string()
            } else {
                format!("{count} packages that weren't on your list were")
            };
            body.push(format!(
                "{were} removed too. Tidewise didn't ask pacman for that; a script or another program may have done \
                 it. Check Apps, and pacman's log under technical details."
            ));
            technical.push(PACMAN_LOG.to_string());
        }
        let title = if extra.is_some() {
            format!("{subject} uninstalled, and more went with it")
        } else {
            format!("{subject} partly uninstalled")
        };
        return CardView {
            technical,
            ..back(title, body)
        };
    }
    let count = plan.items.len();
    let removed = if count == 1 {
        "1 package was removed.".to_string()
    } else {
        format!("{count} packages were removed.")
    };
    let body = match total_size(plan, sizes) {
        Some(total) => format!("{removed} About {} is free again.", format_size(total)),
        None => removed,
    };
    back(format!("{subject} uninstalled"), vec![body])
}

const PROTECTED_UNREADABLE: &str = "Tidewise couldn't work out which packages are protected, so it didn't remove \
                                    anything. Nothing was changed.";

/// The card of a dry run that could not be made.
pub fn check_error_card(error: &RemovalError) -> CardView {
    let body = match error {
        RemovalError::Unreadable { .. } | RemovalError::UnknownOwner { .. } => {
            PROTECTED_UNREADABLE.to_string()
        }
        RemovalError::Pacman(_) => {
            "Tidewise couldn't check what would be removed. Nothing was changed.".to_string()
        }
    };
    CardView {
        technical: vec![error.to_string()],
        ..refused("Tidewise couldn't uninstall that".to_string(), body)
    }
}

/// The helper could not read what is protected, so it removed nothing.
pub fn protected_unreadable_card() -> CardView {
    refused(
        "Tidewise couldn't uninstall that".to_string(),
        PROTECTED_UNREADABLE.to_string(),
    )
}

/// The helper's own refusal of a protected package, when the app's dry run does not see it: its name and family, and
/// never a command that removes it (nothing is known about the sign-in screen).
pub fn helper_protected_card(
    found: &ProtectedPackage,
    targets: &[String],
    origin: Origin,
) -> CardView {
    let protected = Protected {
        name: found.package.as_str().to_string(),
        family: match found.family {
            ProtectedKind::Core => ProtectedFamily::Core,
            ProtectedKind::Kernel => ProtectedFamily::Kernel,
            ProtectedKind::Bootloader => ProtectedFamily::Bootloader,
            ProtectedKind::Desktop => ProtectedFamily::Desktop,
            ProtectedKind::Audio => ProtectedFamily::Audio,
            ProtectedKind::Network => ProtectedFamily::Network,
            ProtectedKind::Held => ProtectedFamily::Held,
        },
    };
    if targets.contains(&protected.name) {
        target_card(&protected, &[])
    } else {
        pulled_in_card(&[protected], targets, origin, &[])
    }
}

/// The card of a removal that did not end well (the refusals have their own cards).
pub fn failure_card(failure: &JobFailure, listed: usize, lock: LockAge) -> CardView {
    let lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    let mut card = CardView {
        title: "Tidewise couldn't uninstall that".to_string(),
        primary: Some((Primary::BackToApps, "Back to Apps".to_string())),
        ..CardView::default()
    };
    let (end, notices, step) = match failure {
        JobFailure::NotSent(error) => {
            card.body = vec![
                "Tidewise made a request its helper would refuse. Nothing was changed.".to_string(),
            ];
            card.technical = vec![format!("{error:?}")];
            return card;
        }
        JobFailure::Ended { end, notices, step } => (end, notices, *step),
    };
    let body = match end {
        JobEnd::Finished(Outcome::Error(kind)) => {
            let words = failure_words(kind, notices, listed, Screen::Install, lock, step);
            match words.title {
                Title::Default => {}
                Title::Ended => card.title = "The removal ended with an error".to_string(),
                Title::Own(title) => card.title = title,
            }
            card.technical = words.technical;
            card.commands = words.commands;
            let mut body = vec![words.body];
            if words.report {
                body.push(REPORT.to_string());
            }
            if words.notice_lines {
                body.extend(notices.iter().map(|notice| notice_line(notice, listed)));
            }
            card.body = body;
            return card;
        }
        JobEnd::NotAuthorised { stderr } => {
            card.technical = lines(stderr);
            NOT_AUTHORISED.to_string()
        }
        JobEnd::NoPolkitAgent { stderr } => {
            card.technical = lines(stderr);
            NO_POLKIT_AGENT.to_string()
        }
        JobEnd::HelperMissing => {
            "Tidewise's helper is not installed, so Tidewise can't uninstall anything. Reinstall \
                                  Tidewise. Nothing was changed."
                .to_string()
        }
        JobEnd::HelperRefusedToStart { stderr } => {
            card.technical = lines(stderr);
            "Tidewise's helper refused to start. Nothing was changed.".to_string()
        }
        JobEnd::CouldNotProtectJob { stderr } => {
            card.technical = lines(stderr);
            CANNOT_PROTECT_JOB.to_string()
        }
        JobEnd::CouldNotStart { reason } => {
            card.technical = lines(reason);
            "Tidewise could not start the password window. Nothing was changed.".to_string()
        }
        // The model shows the first two itself; if one got here, nothing is claimed.
        JobEnd::Finished(Outcome::Ok) | JobEnd::PromptClosed => unknown_result_words("removal"),
        JobEnd::NoResult { stderr, .. } => {
            card.technical = lines(stderr);
            unknown_result_words("removal")
        }
    };
    let unknown = body == unknown_result_words("removal");
    card.body = vec![body];
    if unknown {
        card.commands = vec![CHECK_LOCK_IN_USE.to_string()];
        card.after = AFTER_UNKNOWN_RESULT.to_string();
    }
    card
}

/// The card of a removal that is over and was not started here. Its sizes are not known.
pub fn over_card(over: &Over) -> CardView {
    let Action::Remove(remove) = &over.action else {
        return CardView::default();
    };
    let plan = RemovalPlan {
        items: remove
            .transaction
            .iter()
            .map(|item| RemovalItem {
                name: item.name.clone(),
                version: item.version.clone(),
                picked: remove.targets.contains(&item.name),
                optional_for: Vec::new(),
            })
            .collect(),
    };
    let listed = plan.items.len();
    let failed = |end| {
        failure_card(
            &JobFailure::Ended {
                end,
                notices: over.notices.clone(),
                step: over.step,
            },
            listed,
            // What is there now is not that job's lock.
            LockAge::Absent,
        )
    };
    let mut card = match &over.outcome {
        Some(Outcome::Ok) => done_card(&plan, &remove.targets, &HashMap::new(), &over.notices),
        Some(Outcome::Error(ErrorKind::HelperStopped(StopReason::ProtectedSetUnreadable))) => {
            protected_unreadable_card()
        }
        // The shared words for this one speak of installing.
        Some(Outcome::Error(ErrorKind::TransactionChanged)) => refused(
            "Tidewise couldn't uninstall that".to_string(),
            "The list changed since you looked. Nothing was changed.".to_string(),
        ),
        Some(outcome) => failed(JobEnd::Finished(outcome.clone())),
        None => failed(JobEnd::NoResult {
            exit: None,
            unreadable: 0,
            stderr: String::new(),
        }),
    };
    if over.while_closed {
        let ran = ran_while_closed(
            &over.action,
            &local_time(over.id.started_at),
            over.finished_at.map(local_time).as_deref(),
        );
        card.body.insert(0, ran);
    }
    card.technical.extend(over.lines.iter().cloned());
    card.primary = Some((Primary::BackToApps, "Back to Apps".to_string()));
    card.secondary = String::new();
    card
}

/// The amber note for a done card, if the helper said it could not check what was removed.
pub fn check_note(notices: &[Notice]) -> String {
    if notices.contains(&Notice::RemovalCheckSkipped) {
        CHECK_SKIPPED.to_string()
    } else {
        String::new()
    }
}

/// The words for a family inside a sentence.
pub fn family_phrase(family: ProtectedFamily, name: &str, sign_in_screen: bool) -> &'static str {
    match family {
        ProtectedFamily::Core if name == "base" => "part of base",
        ProtectedFamily::Core => "part of pacman or systemd",
        ProtectedFamily::Kernel if is_firmware(name) => "your kernel's firmware or microcode",
        ProtectedFamily::Kernel => "a kernel",
        ProtectedFamily::Bootloader => "your bootloader",
        ProtectedFamily::Desktop if sign_in_screen => "your sign-in screen",
        ProtectedFamily::Desktop => "part of your desktop",
        ProtectedFamily::Audio => "your sound",
        ProtectedFamily::Network => "your network",
        ProtectedFamily::Held => "a package kept by HoldPkg",
    }
}

/// The words on the shield row of a protected package.
pub fn shield_words(family: ProtectedFamily, name: &str, sign_in_screen: bool) -> String {
    let words = match family {
        ProtectedFamily::Desktop if sign_in_screen => "Your sign-in screen",
        ProtectedFamily::Desktop => "Part of your desktop",
        ProtectedFamily::Kernel if is_firmware(name) => "Your kernel's firmware or microcode",
        ProtectedFamily::Kernel => "A kernel",
        ProtectedFamily::Bootloader => "Your bootloader",
        ProtectedFamily::Audio => "Sound",
        ProtectedFamily::Network => "Network",
        ProtectedFamily::Core if name == "base" => "Part of base",
        ProtectedFamily::Core => "Part of pacman or systemd",
        ProtectedFamily::Held => "Kept by HoldPkg in your pacman settings",
    };
    format!("{words}. Tidewise keeps it.")
}

/// "a", "a and b", "a, b and c".
fn joined(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn packages(count: usize) -> String {
    if count == 1 {
        "1 package".to_string()
    } else {
        format!("{count} packages")
    }
}

const BACK: &str = "Back";
/// Where pacman writes down every change.
const PACMAN_LOG: &str = "/var/log/pacman.log";
/// The amber note when the helper could not compare the installed lists.
pub const CHECK_SKIPPED: &str = "Tidewise couldn't check afterwards which packages were removed, because it couldn't \
                                 read the installed list. Apps shows what is installed now.";

#[cfg(test)]
mod tests {
    use super::*;
    use tidewise_pacman::ProtectedFamily as Family;

    const MB: u64 = 1_000_000;

    fn item(name: &str, picked: bool, optional_for: &[&str]) -> RemovalItem {
        RemovalItem {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            picked,
            optional_for: strings(optional_for),
        }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    fn plan(items: Vec<RemovalItem>) -> RemovalPlan {
        RemovalPlan { items }
    }

    fn sizes() -> HashMap<String, u64> {
        [("vlc", 40 * MB), ("libx", 10 * MB), ("liby", MB)]
            .into_iter()
            .map(|(name, size)| (name.to_string(), size))
            .collect()
    }

    fn protected(found: &[(&str, Family)]) -> RemovalCheck {
        RemovalCheck::Protected(
            found
                .iter()
                .map(|(name, family)| Protected {
                    name: name.to_string(),
                    family: *family,
                })
                .collect(),
        )
    }

    fn install(name: &str, family: Family, sign_in_screen: bool) -> ProtectedInstall {
        ProtectedInstall {
            name: name.to_string(),
            family,
            sign_in_screen,
        }
    }

    fn card(check: RemovalCheck, targets: &[&str], origin: Origin) -> CardView {
        refusal_card(&check, &strings(targets), origin, &[]).expect("a refusal card")
    }

    #[test]
    fn the_review_of_one_package_and_what_goes_with_it() {
        let plan = plan(vec![item("vlc", true, &[]), item("libx", false, &[])]);
        let view = review_card(&plan, Origin::Package, &sizes());
        assert_eq!(view.title, "Uninstall vlc?");
        assert_eq!(
            view.body,
            ["2 packages will be removed. This frees about 50.0 MB."]
        );
        let headings: Vec<&str> = view.sections.iter().map(|s| s.heading.as_str()).collect();
        assert_eq!(
            headings,
            ["You chose", "Also removed: nothing else needs them"]
        );
        assert_eq!(view.sections[0].rows[0].size, "about 40.0 MB");
        assert_eq!(view.sections[1].rows[0].name, "libx");
        assert_eq!(
            view.after,
            "Settings files you changed are kept, with .pacsave added to their names."
        );
        assert_eq!(
            view.technical,
            ["pacman -Rs vlc", "vlc 1.0-1", "libx 1.0-1"]
        );
        assert_eq!(
            view.primary,
            Some((Primary::Uninstall, "Uninstall 2 packages".to_string()))
        );
        assert_eq!(view.secondary, "Back");
        assert_eq!(view.footnote, "Next: one password prompt for all 2.");
        assert!(view.notes.is_empty());
    }

    #[test]
    fn a_review_of_one_package_alone_has_one_heading_and_names_it_on_the_button() {
        let view = review_card(
            &plan(vec![item("vlc", true, &[])]),
            Origin::Package,
            &sizes(),
        );
        assert_eq!(
            view.body,
            ["1 package will be removed. This frees about 40.0 MB."]
        );
        assert_eq!(view.sections.len(), 1);
        assert_eq!(
            view.primary,
            Some((Primary::Uninstall, "Uninstall vlc".to_string()))
        );
        assert_eq!(view.footnote, "Next: one password prompt.");
    }

    #[test]
    fn a_size_that_is_not_known_is_left_out_of_the_row_and_the_total() {
        let view = review_card(
            &plan(vec![item("vlc", true, &[]), item("other", false, &[])]),
            Origin::Package,
            &sizes(),
        );
        assert_eq!(view.sections[1].rows[0].size, "");
        assert_eq!(view.body, ["2 packages will be removed."]);
    }

    #[test]
    fn the_review_from_the_orphans_counts_what_pacman_removes() {
        let view = review_card(
            &plan(vec![item("libx", true, &[]), item("liby", false, &[])]),
            Origin::Orphans,
            &sizes(),
        );
        assert_eq!(view.title, "Remove 2 packages that aren't needed?");
        let one = review_card(
            &plan(vec![item("libx", true, &[])]),
            Origin::Orphans,
            &sizes(),
        );
        assert_eq!(one.title, "Remove 1 package that isn't needed?");
    }

    #[test]
    fn optional_use_is_said_on_the_row_and_in_an_amber_note() {
        let plan = plan(vec![
            item("vlc", true, &["mpv"]),
            item("libx", false, &["gimp", "kate"]),
        ]);
        let view = review_card(&plan, Origin::Package, &sizes());
        assert_eq!(view.sections[0].rows[0].chip, "used by mpv");
        assert_eq!(view.sections[1].rows[0].chip, "used by gimp and 1 more");
        assert_eq!(
            view.notes,
            [
                "mpv uses vlc for some features. They stop working until you install it again.",
                "libx goes too. gimp and kate use it for some features, which stop working until you install libx \
                 again.",
            ]
        );
    }

    #[test]
    fn three_notes_show_and_all_of_them_are_in_the_technical_details() {
        let items = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|name| item(name, true, &["app"]))
            .collect();
        let view = review_card(&plan(items), Origin::Orphans, &HashMap::new());
        assert_eq!(view.notes.len(), 4);
        assert_eq!(view.notes[3], "and 2 more");
        assert!(
            view.technical
                .iter()
                .any(|line| line.starts_with("app uses e for some features.")),
            "{:?}",
            view.technical
        );
    }

    #[test]
    fn a_needed_target_names_who_needs_it_once_each_and_offers_no_removal() {
        let need = |target: &str, by: &str| Need {
            target: target.to_string(),
            dependency: target.to_string(),
            required_by: by.to_string(),
            line: format!(":: removing {target} breaks dependency '{target}' required by {by}"),
        };
        let needs = vec![
            need("libx", "vlc"),
            need("libx", "mpv"),
            need("liby", "vlc"),
            need("libx", "gimp"),
            need("libx", "kate"),
        ];
        let one = card(
            RemovalCheck::Needed(vec![need("libx", "vlc")]),
            &["libx"],
            Origin::Package,
        );
        assert_eq!(one.title, "libx can't be uninstalled on its own");
        assert_eq!((one.list, one.show_all), (strings(&["vlc"]), String::new()));
        let view = card(
            RemovalCheck::Needed(needs),
            &["libx", "liby"],
            Origin::Orphans,
        );
        assert_eq!(
            view.title,
            "libx and liby can't be uninstalled on their own"
        );
        assert_eq!(
            view.body,
            [
                "Other installed packages need it, and removing it would break them, so Tidewise won't. Nothing was \
              changed. If you don't need them, uninstall them first."
            ]
        );
        assert_eq!(view.list_heading, "Needed by");
        assert_eq!(view.list, ["vlc", "mpv", "gimp", "kate"]);
        assert_eq!(view.show_all, "Show all 4");
        assert_eq!(view.technical.len(), 5);
        assert!(view.technical[0].starts_with(":: removing libx"));
        assert_eq!((view.primary, view.commands.len()), (None, 0));
        assert_eq!(view.secondary, "Back");
    }

    #[test]
    fn a_protected_package_that_would_be_pulled_in_is_named_with_the_way_to_keep_it() {
        let view = card(
            protected(&[("linux", Family::Kernel)]),
            &["vlc"],
            Origin::Package,
        );
        assert_eq!(view.title, "Uninstalling vlc would also remove a kernel");
        assert_eq!(
            view.body,
            [
                "It was the only package that needed linux, so pacman would remove it too. Tidewise never removes a \
              kernel. Nothing was changed."
            ]
        );
        assert_eq!(
            view.command_intro,
            "To keep linux and still uninstall vlc, mark it as installed by you in a terminal, then try again:"
        );
        assert_eq!(view.commands, ["sudo pacman -D --asexplicit linux"]);
        assert_eq!(view.primary, None);
    }

    #[test]
    fn from_the_orphans_the_card_speaks_of_the_ticked_packages() {
        let view = card(
            protected(&[("pipewire", Family::Audio)]),
            &["a", "b"],
            Origin::Orphans,
        );
        assert_eq!(
            view.title,
            "Removing the packages you ticked would also remove pipewire"
        );
        assert_eq!(
            view.body,
            [
                "One of them was the only package that needed it, so pacman would remove it too. Tidewise keeps your \
              sound. Nothing was changed."
            ]
        );
        assert_eq!(
            view.command_intro,
            "Untick the package that uses it, or mark pipewire as installed by you in a terminal:"
        );
        assert_eq!(view.commands, ["sudo pacman -D --asexplicit pipewire"]);
    }

    #[test]
    fn several_pulled_in_protected_packages_make_one_card() {
        let view = card(
            protected(&[("linux", Family::Kernel), ("iwd", Family::Network)]),
            &["vlc"],
            Origin::Package,
        );
        assert_eq!(
            view.title,
            "Uninstalling vlc would also remove protected packages"
        );
        assert_eq!(
            view.body,
            [
                "pacman would remove linux (a kernel) and iwd (your network) too, because nothing else needs them. \
              Tidewise never removes those. Nothing was changed."
            ]
        );
        assert_eq!(
            view.commands,
            [
                "sudo pacman -D --asexplicit linux",
                "sudo pacman -D --asexplicit iwd"
            ]
        );
    }

    #[test]
    fn a_desktop_target_gets_the_command_but_the_sign_in_screen_does_not() {
        let desktop = protected(&[("gnome-shell", Family::Desktop)]);
        let view = refusal_card(
            &desktop,
            &strings(&["gnome-shell"]),
            Origin::Package,
            &[install("gnome-shell", Family::Desktop, false)],
        )
        .unwrap();
        assert_eq!(view.title, "gnome-shell is a desktop, so Tidewise keeps it");
        assert_eq!(
            view.body,
            [
                "Tidewise keeps every desktop it knows, even one you don't use, because removing the one you sign in to \
              would leave you without a desktop. Nothing was changed."
            ]
        );
        assert_eq!(
            view.command_intro,
            "If you're sure you don't use it, you can remove it in a terminal:"
        );
        assert_eq!(view.commands, ["sudo pacman -Rs gnome-shell"]);

        let greeter = protected(&[("sddm", Family::Desktop)]);
        let view = refusal_card(
            &greeter,
            &strings(&["sddm"]),
            Origin::Package,
            &[install("sddm", Family::Desktop, true)],
        )
        .unwrap();
        assert_eq!(
            view.title,
            "sddm is your sign-in screen, so Tidewise keeps it"
        );
        assert_eq!(
            view.body,
            [
                "Tidewise never removes your sign-in screen: a mistake there can stop your computer from starting or \
              connecting. Nothing was changed."
            ]
        );
        assert!(view.commands.is_empty() && view.command_intro.is_empty());

        // Nothing is known about it: no command is offered.
        let view = card(
            protected(&[("sddm", Family::Desktop)]),
            &["sddm"],
            Origin::Package,
        );
        assert!(view.commands.is_empty(), "{:?}", view.commands);
    }

    #[test]
    fn every_other_family_target_has_no_command_and_a_target_wins_over_a_pulled_in_one() {
        for (name, family, phrase) in [
            ("grub", Family::Bootloader, "your bootloader"),
            ("linux", Family::Kernel, "a kernel"),
            (
                "amd-ucode",
                Family::Kernel,
                "your kernel's firmware or microcode",
            ),
            ("pipewire", Family::Audio, "your sound"),
            ("iwd", Family::Network, "your network"),
            ("systemd", Family::Core, "part of pacman or systemd"),
            ("base", Family::Core, "part of base"),
            ("vim", Family::Held, "a package kept by HoldPkg"),
        ] {
            let view = card(
                protected(&[("zzz", Family::Audio), (name, family)]),
                &[name],
                Origin::Package,
            );
            assert!(
                view.title.starts_with(&format!("{name} is ")),
                "{}",
                view.title
            );
            assert_eq!(
                view.body,
                [format!(
                    "Tidewise never removes {phrase}: a mistake there can stop your computer from starting or \
                     connecting. Nothing was changed."
                )]
            );
            assert!(view.commands.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_package_that_is_gone_offers_a_refresh() {
        let one = card(
            RemovalCheck::NotInstalled(strings(&["vlc"])),
            &["vlc"],
            Origin::Package,
        );
        assert_eq!(one.title, "vlc isn't installed any more");
        assert_eq!(
            one.body,
            [
                "It was removed after Apps read the list, perhaps in a terminal. Nothing was changed."
            ]
        );
        assert_eq!(
            one.primary,
            Some((Primary::Refresh, "Refresh Apps".to_string()))
        );
        assert!(one.list.is_empty());

        let two = card(
            RemovalCheck::NotInstalled(strings(&["a", "b"])),
            &["a", "b", "c"],
            Origin::Orphans,
        );
        assert_eq!(
            two.title,
            "2 of the packages you chose aren't installed any more"
        );
        assert_eq!(two.list, ["a", "b"]);
    }

    #[test]
    fn a_group_name_gets_the_command_to_remove_it_by_hand() {
        let one = card(
            RemovalCheck::GroupName(strings(&["rhvoice"])),
            &["rhvoice"],
            Origin::Package,
        );
        assert_eq!(one.title, "rhvoice is also the name of a group");
        assert_eq!(
            one.body,
            [
                "Tidewise can't be sure pacman would remove only the package, so it won't. Nothing was changed. You can \
              remove it in a terminal:"
            ]
        );
        assert_eq!(one.commands, ["sudo pacman -Rs rhvoice"]);
        assert_eq!(one.primary, None);
        let two = card(
            RemovalCheck::GroupName(strings(&["a", "b"])),
            &["a", "b"],
            Origin::Orphans,
        );
        assert_eq!(
            two.title,
            "2 of the packages you chose are also names of groups"
        );
        assert_eq!(two.commands, ["sudo pacman -Rs a", "sudo pacman -Rs b"]);
    }

    #[test]
    fn pacmans_holdpkg_question_names_no_package() {
        let view = card(RemovalCheck::Held, &["vlc"], Origin::Package);
        assert_eq!(
            view.title,
            "Uninstalling vlc would also remove a package kept by HoldPkg"
        );
        assert_eq!(
            view.body,
            ["Tidewise never removes those. Nothing was changed."]
        );
        let view = card(RemovalCheck::Held, &["a", "b"], Origin::Orphans);
        assert_eq!(
            view.title,
            "Removing the packages you ticked would also remove a package kept by HoldPkg"
        );
    }

    #[test]
    fn a_list_is_not_a_refusal() {
        let check = RemovalCheck::Listed(plan(vec![item("vlc", true, &[])]));
        assert_eq!(refusal_card(&check, &[], Origin::Package, &[]), None);
    }

    #[test]
    fn the_done_card_says_what_went_and_what_it_freed() {
        let plan = plan(vec![item("vlc", true, &[]), item("libx", false, &[])]);
        let view = done_card(&plan, &strings(&["vlc"]), &sizes(), &[]);
        assert_eq!(view.title, "vlc is uninstalled");
        assert_eq!(
            view.body,
            ["2 packages were removed. About 50.0 MB is free again."]
        );
        assert_eq!(
            view.primary,
            Some((Primary::BackToApps, "Back to Apps".to_string()))
        );
        assert!(view.notes.is_empty() && view.secondary.is_empty());

        let many = done_card(&plan, &strings(&["vlc", "libx"]), &HashMap::new(), &[]);
        assert_eq!(many.title, "2 packages are uninstalled");
        assert_eq!(many.body, ["2 packages were removed."]);
    }

    #[test]
    fn a_skipped_after_check_claims_nothing_about_what_was_removed() {
        let plan = plan(vec![item("vlc", true, &[])]);
        let view = done_card(
            &plan,
            &strings(&["vlc"]),
            &sizes(),
            &[Notice::RemovalCheckSkipped],
        );
        assert_eq!(view.title, "pacman finished");
        assert_eq!(view.body, ["pacman reported success."]);
        assert_eq!(view.notes, [CHECK_SKIPPED]);
    }

    #[test]
    fn what_the_after_check_found_is_said_with_the_missing_ones_first() {
        let plan = plan(vec![item("vlc", true, &[])]);
        let done = |notices: &[Notice]| done_card(&plan, &strings(&["vlc"]), &sizes(), notices);

        let partly = done(&[Notice::RemovalIncomplete(2)]);
        assert_eq!(partly.title, "vlc is partly uninstalled");
        assert_eq!(
            partly.body,
            [
                "2 packages from your list are still installed. pacman reported success, so something put them back or \
              kept them. Apps shows what is installed now."
            ]
        );

        let more = done(&[Notice::RemovedNotListed(1)]);
        assert_eq!(more.title, "vlc is uninstalled, and more went with it");
        assert_eq!(
            more.body,
            [
                "1 package that wasn't on your list was removed too. Tidewise didn't ask pacman for that; a script or \
              another program may have done it. Check Apps, and pacman's log under technical details."
            ]
        );
        assert_eq!(more.technical, ["/var/log/pacman.log"]);

        let both = done(&[Notice::RemovedNotListed(3), Notice::RemovalIncomplete(1)]);
        assert_eq!(both.title, "vlc is uninstalled, and more went with it");
        assert_eq!(both.body.len(), 2);
        assert!(both.body[0].starts_with("1 package from your list is still installed."));
        assert!(both.body[1].starts_with("3 packages that weren't on your list were removed too."));
    }

    #[test]
    fn the_shield_row_names_the_family() {
        for (name, family, sign_in, words) in [
            ("kwin", Family::Desktop, false, "Part of your desktop"),
            ("sddm", Family::Desktop, true, "Your sign-in screen"),
            ("linux", Family::Kernel, false, "A kernel"),
            (
                "linux-firmware-amdgpu",
                Family::Kernel,
                false,
                "Your kernel's firmware or microcode",
            ),
            ("grub", Family::Bootloader, false, "Your bootloader"),
            ("pipewire", Family::Audio, false, "Sound"),
            ("iwd", Family::Network, false, "Network"),
            ("pacman", Family::Core, false, "Part of pacman or systemd"),
            ("base", Family::Core, false, "Part of base"),
            (
                "vim",
                Family::Held,
                false,
                "Kept by HoldPkg in your pacman settings",
            ),
        ] {
            assert_eq!(
                shield_words(family, name, sign_in),
                format!("{words}. Tidewise keeps it."),
                "{name}"
            );
        }
    }
}
