//! The jobs: install and update the system (threats T-09, T-10, T-11, T-12, T-17, T-18). "Update system and install"
//! is refused (decision 0010).
//!
//! Every flow is a function of the (already validated) request and a `Runner`, so each path is a unit test with a
//! scripted fake. The order is the point:
//!
//! Both first:  lock look -> `pacman-conf DBPath` must name `/var/lib/pacman` (review R-01 of 6.20a).
//!
//! Install:   lock look -> `-Qu` (pending updates block a plain install) -> dry run must equal the confirmed list ->
//!            nothing goes back to an older version (`-Q`, `vercmp`) -> each chosen provider provides its
//!            dependency (`-Si`) -> pacman's own check (`-Sw` in the private folder on
//!            a copy of the real lists: no question, no unknown line; golden rule 10) -> real `-S --noconfirm --ask 66`
//!            -> `-D --asdeps` for the chosen providers -> post-check.
//! Update:    lock look -> private folder made and checked -> private lock look -> `-Sy` on the PRIVATE copy of the
//!            lists -> dry run `-Su` on the private copy must equal the confirmed list -> no replacement (`-Q`, `-Si`,
//!            `-T`) -> no downgrade (`vercmp`) -> pacman's own check (`-Suw` there; golden rule 10) -> the
//!            refreshed lists are moved into the real `sync/` -> dry run on the real lists must equal it again ->
//!            real `-Su` (no `-y`) -> `-D --asdeps` -> post-check.
//!            No command refreshes the real lists, so a refusal leaves them as they were (decision 0007, R-02).
//!
//! After every real run each confirmed item is checked with `pacman -Q`; the number that are not installed at the
//! confirmed version (a declined replacement, which `--print` still lists, or a change by another package manager in
//! between) is reported as a `Notice`, count only. Nothing here removes, creates or fixes `db.lck`: it is only looked
//! at, and pacman's own advice about it is never shown (golden rule 9).

use std::collections::{HashMap, HashSet};

use tidewise_helper_protocol::{
    Action, Details, Downgrade, ErrorKind, Event, Install, Notice, Outcome, PackageRef, Phase,
    Progress, Request, Step as Starting, StopReason, TransactionItem,
};
use tidewise_pacman::{
    CheckVerdict, Dependency, InstallDecision, PackageDetails, PackageRef as ListedRef,
    PendingUpdate, VersionChange, dependency_text, install_decision, installed_is_newer,
    judge_check, listed_replacements, parse_qu, parse_si, version_change,
};

use crate::cache_clean::{CacheCounts, clean_job};
use crate::downloads::parse_cache_folders;
use crate::journal_trim::{JournalCounts, trim_job};
use crate::lists::{CheckCache, CheckFolder, ListsError, MoveError};
use crate::output::{
    Printed, count_not_installed, installed_names, installed_versions, is_lock_failure,
    is_standard_database_path, parse_print_sized, removed_names, same_packages, same_transaction,
};
use crate::pacman_args::PacmanCommand;
use crate::progress::ProgressTracker;
use crate::relay::{Relay, Sample};
use crate::runner::{RunOutput, Runner, RunnerError};
use crate::uninstall::{remove_job, skipped};

/// Whether the "did any package disappear?" check ran. A check that did not run must never look like a clean pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemovalCheck {
    /// No real run started, so there was nothing to compare (a refusal, or pacman could not be started).
    #[default]
    NotRun,
    /// Both `pacman -Q` lists were read and compared.
    Done,
    /// A real run happened but one of the two lists could not be read, so nothing was compared.
    Skipped,
}

/// What an update did to the REAL package lists. The journal says it in one fixed field (`TIDEWISE_LISTS`), because
/// pacman does not log the move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListsState {
    /// No list was renamed into the real `sync/`: the real lists are as they were.
    Untouched,
    /// At least one refreshed list was renamed into the real `sync/`.
    Moved,
}

/// How a job ended, and what the notices said (the same counts go to the journal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobResult {
    pub outcome: Outcome,
    /// Confirmed items not installed at the confirmed version after the run.
    pub not_installed: u32,
    /// Packages that were installed before the real run and are gone after it.
    pub removed: u32,
    pub removal_check: RemovalCheck,
    /// After a removal: confirmed packages that are still installed.
    pub incomplete: u32,
    /// After a removal: packages that are gone and were not on the confirmed list.
    pub not_listed: u32,
    /// Only for an update (plain installs never touch the lists): what happened to the real lists.
    pub lists: Option<ListsState>,
    /// Lines of pacman's output that the per-second limit kept from the app.
    pub lines_not_shown: u32,
    /// Only for a cache clean that got to its removals.
    pub cache: Option<CacheCounts>,
    /// Only for a journal trim that got to its removals.
    pub journal: Option<JournalCounts>,
}

/// Runs the job the request asks for. Progress and notices go to `on_event`; the caller prints the final line.
pub fn run_job(
    request: &Request,
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
) -> JobResult {
    let mut not_shown = 0;
    let (step, counts) = match &request.action {
        Action::Install(install) => install_job(install, runner, on_event, &mut not_shown),
        Action::UpdateSystem(update) => {
            update_job(&update.transaction, runner, on_event, &mut not_shown)
        }
        // Deferred until after v0.1 (decision 0010): refused here, before anything runs, whoever sends it. The app
        // never does; the protocol still knows the action.
        Action::UpdateSystemAndInstall(_) => {
            (Err(ErrorKind::ActionNotSupported), Counts::default())
        }
        Action::Remove(remove) => remove_job(remove, runner, on_event, &mut not_shown),
        Action::CleanPackageCache(clean) => clean_job(clean, runner, on_event),
        Action::TrimJournal(trim) => trim_job(trim, runner, on_event),
    };
    JobResult {
        outcome: match step {
            Ok(()) => Outcome::Ok,
            Err(kind) => Outcome::Error(kind),
        },
        not_installed: counts.not_installed,
        removed: counts.removed,
        removal_check: counts.removal_check,
        incomplete: counts.incomplete,
        not_listed: counts.not_listed,
        lists: counts.lists,
        lines_not_shown: not_shown,
        cache: counts.cache,
        journal: counts.journal,
    }
}

/// `Err` is the reason the job stopped; the caller turns it into the final line.
pub(crate) type Step = Result<(), ErrorKind>;

/// What the two `pacman -Q` lists said about the real run.
#[derive(Default)]
pub(crate) struct Counts {
    not_installed: u32,
    removed: u32,
    pub(crate) removal_check: RemovalCheck,
    pub(crate) incomplete: u32,
    pub(crate) not_listed: u32,
    lists: Option<ListsState>,
    pub(crate) cache: Option<CacheCounts>,
    journal: Option<JournalCounts>,
}

impl Counts {
    /// Nothing counted but what a journal trim did.
    pub(crate) fn journal(counts: JournalCounts) -> Counts {
        Counts {
            journal: Some(counts),
            ..Counts::default()
        }
    }

    /// Nothing counted but what a cache clean did.
    pub(crate) fn cache(counts: CacheCounts) -> Counts {
        Counts {
            cache: Some(counts),
            ..Counts::default()
        }
    }

    /// Nothing counted, and what the update did to the real lists.
    fn lists(state: ListsState) -> Counts {
        Counts {
            lists: Some(state),
            ..Counts::default()
        }
    }
}

fn install_job(
    install: &Install,
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
    not_shown: &mut u32,
) -> (Step, Counts) {
    let names = names_of(install);
    let before_the_real_run = (|| -> Result<u64, ErrorKind> {
        check_lock(runner)?;
        checking(on_event, total_of(install.transaction.len()));
        starting(on_event, Starting::ReadingDetails);
        check_database_location(runner)?;
        check_nothing_pending(runner)?;
        let download_total = dry_run(
            runner,
            PacmanCommand::DryRunInstall(names.clone()),
            &install.transaction,
        )?;
        let installed =
            read_installed_list(runner).ok_or_else(|| stop(StopReason::InstalledListUnreadable))?;
        check_downgrades(runner, &installed, &install.transaction)?;
        check_answers(runner, install)?;
        starting(on_event, Starting::CheckingChoices);
        check_install(runner, names.clone(), &install.transaction)?;
        Ok(download_total)
    })();
    let download_total = match before_the_real_run {
        Ok(total) => total,
        Err(kind) => return (Err(kind), Counts::default()),
    };

    let mut tracker = ProgressTracker::new(total_of(install.transaction.len()));
    real_run_and_after(
        runner,
        on_event,
        &mut tracker,
        &RealRun {
            command: PacmanCommand::RealInstall(names),
            transaction: &install.transaction,
            providers: &providers_of(install),
            download_total,
        },
        not_shown,
    )
}

/// A full system update. It names no packages: the commands that could take targets are given none.
fn update_job(
    transaction: &[TransactionItem],
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
    not_shown: &mut u32,
) -> (Step, Counts) {
    // Until a list is renamed into the real `sync/`, every way out leaves the real lists untouched.
    let untouched = || Counts::lists(ListsState::Untouched);
    if let Err(kind) = check_lock(runner) {
        return (Err(kind), untouched());
    }
    checking(on_event, total_of(transaction.len()));
    if let Err(kind) = check_database_location(runner) {
        return (Err(kind), untouched());
    }
    if let Err(error) = runner.prepare_private_lists() {
        return (Err(lists_failure(error)), untouched());
    }
    // A look, not a guarantee (decision 0007): a lock that appears right after is still refused by pacman itself.
    if runner.private_lock_present() {
        return (Err(private_lock_left()), untouched());
    }
    let mut tracker = ProgressTracker::new(total_of(transaction.len()));

    starting(on_event, Starting::GettingLists);
    // The one and only sync of the job, and of the PRIVATE copy. The real lists are refreshed by nothing: they are
    // replaced by the lists this sync made, after the dry run on them equals the confirmed list (golden rule 4).
    let lists = runner.watch_lists();
    let mut relay = Relay::new(&mut tracker, lists, not_shown);
    let synced = runner.run_watched(&PacmanCommand::PrivateSync, &mut |seen| {
        relay.seen(seen, on_event)
    });
    relay.finish(on_event);
    let synced = match synced {
        Ok(output) => output,
        Err(error) => return (Err(runner_failure(error)), untouched()),
    };
    if synced.exit != Some(0) || synced.timed_out {
        return (Err(failure_of(&synced)), untouched());
    }

    starting(on_event, Starting::ReadingDetails);
    if let Err(kind) = dry_run(
        runner,
        PacmanCommand::PrivateDryRunUpdate(Vec::new()),
        transaction,
    ) {
        return (Err(kind), untouched());
    }

    // No replacement, and nothing goes back to an older version.
    if let Err(kind) = check_replacements(runner, transaction)
        .and_then(|installed| check_downgrades(runner, &installed, transaction))
    {
        return (Err(kind), untouched());
    }

    // Golden rule 10: an update names no providers, so pacman must have no question at all.
    starting(on_event, Starting::CheckingChoices);
    if let Err(kind) = ask_pacman(runner, PacmanCommand::CheckUpdate, transaction) {
        return (Err(kind), untouched());
    }

    let after_the_move = match runner.move_lists_in() {
        // Nothing to move (no list passed the allow-list) leaves the real lists as they were: say so (review R-05).
        Ok(0) => ListsState::Untouched,
        Ok(_) => ListsState::Moved,
        Err(MoveError { error, renamed }) => {
            // A move that stopped half way has changed the real lists, and the journal must say so.
            let state = if renamed > 0 {
                ListsState::Moved
            } else {
                ListsState::Untouched
            };
            return (Err(lists_failure(error)), Counts::lists(state));
        }
    };

    // The same check again, on the real lists: another root process may have changed them since (T-09).
    starting(on_event, Starting::CheckingAgain);
    let download_total = match dry_run(runner, PacmanCommand::DryRunUpdate(Vec::new()), transaction)
    {
        Ok(total) => total,
        Err(kind) => return (Err(kind), Counts::lists(after_the_move)),
    };
    let (step, mut counts) = real_run_and_after(
        runner,
        on_event,
        &mut tracker,
        &RealRun {
            command: PacmanCommand::RealUpdate(Vec::new()),
            transaction,
            providers: &[],
            download_total,
        },
        not_shown,
    );
    counts.lists = Some(after_the_move);
    (step, counts)
}

/// No replacement (decision of 27 Nov, reviews 6.5 R-01 and T-01), judged on the PRIVATE copy and before anything is
/// moved, so a refusal leaves the real lists as they were: a listed package, installed or not, that replaces an
/// installed one, its own name included. The real run declines it and may then upgrade the replaced package and what
/// that needs, none of it listed. Answered as a changed transaction: the app then looks again and shows why.
///
/// Returns the `pacman -Q` answer it read, for the next check.
fn check_replacements(
    runner: &mut dyn Runner,
    transaction: &[TransactionItem],
) -> Result<String, ErrorKind> {
    let listing =
        read_installed_list(runner).ok_or_else(|| stop(StopReason::InstalledListUnreadable))?;
    let installed: HashSet<String> = installed_names(&listing).into_iter().collect();
    let details = read_details(runner, transaction, PacmanCommand::PrivatePackageDetails)?;
    let listed_details: Vec<&PackageDetails> = transaction
        .iter()
        .filter_map(|item| details.get(&listed_ref(&item.repo, &item.name)))
        .collect();

    let replacements = listed_replacements(
        &listed_details,
        |name| installed.contains(name),
        // A version that cannot be written as an argument counts as fitting: refuse rather than guess.
        |old| match dependency_text(old) {
            Some(_) => satisfied(&mut *runner, old),
            None => Ok(true),
        },
    )?;
    if replacements.is_empty() {
        Ok(listing)
    } else {
        Err(ErrorKind::TransactionChanged)
    }
}

/// No downgrades through Tidewise (WBS 6.20): pacman downgrades a dependency without asking or warning, so every listed
/// package that is installed at another version is compared with `vercmp`. `installed` is a `pacman -Q` answer.
fn check_downgrades(
    runner: &mut dyn Runner,
    installed: &str,
    transaction: &[TransactionItem],
) -> Step {
    let versions = installed_versions(installed);
    for item in transaction {
        let installed_version = versions.get(item.name.as_str()).copied();
        let have = match version_change(installed_version, &item.version) {
            VersionChange::None => continue,
            VersionChange::Unreadable => {
                return Err(stop(StopReason::VersionUnreadable));
            }
            VersionChange::Compare { installed } => installed,
        };
        if is_newer(runner, have, &item.version)? {
            return Err(ErrorKind::DowngradeNotSupported(Downgrade {
                package: Details::from_raw(&item.name),
                installed: Details::from_raw(have),
                new: Details::from_raw(&item.version),
            }));
        }
    }
    Ok(())
}

/// Whether `installed` is a newer version than `new`, by pacman's own comparison.
fn is_newer(runner: &mut dyn Runner, installed: &str, new: &str) -> Result<bool, ErrorKind> {
    let unreadable = || stop(StopReason::VersionsNotCompared);
    let command = PacmanCommand::VersionCompare {
        installed: installed.to_string(),
        new: new.to_string(),
    };
    let output = runner.run(&command, &mut |_| {}).map_err(runner_failure)?;
    if output.exit != Some(0) || output.timed_out || output.truncated {
        return Err(unreadable());
    }
    installed_is_newer(&output.stdout).ok_or_else(unreadable)
}

/// `pacman -T`: is this met by what is installed?
fn satisfied(runner: &mut dyn Runner, dependency: &Dependency) -> Result<bool, ErrorKind> {
    let output = runner
        .run(&PacmanCommand::DepTest(dependency.clone()), &mut |_| {})
        .map_err(runner_failure)?;
    match output.exit {
        Some(0) if !output.timed_out => Ok(true),
        // 127: `-T` printed what is not satisfied.
        Some(127) if !output.timed_out => Ok(false),
        _ => Err(failure_of(&output)),
    }
}

/// Said as soon as the job starts: the reads before the real run (with a search for shared libraries) take a
/// while, and the card must not look stuck on the password.
pub(crate) fn checking(on_event: &mut dyn FnMut(Event), total: u32) {
    on_event(Event::Progress(Progress {
        phase: Phase::Checking,
        current: 0,
        total,
    }));
}

/// The lock is only looked at. pacman's own advice about it (to remove the file) is never shown.
pub(crate) fn check_lock(runner: &dyn Runner) -> Step {
    if runner.database_lock_present() {
        Err(ErrorKind::DatabaseLocked)
    } else {
        Ok(())
    }
}

/// The private folder, its copy of the lists and its `local` link are made for pacman's standard database (review R-01
/// of 6.20a): with `DBPath` moved, a check would read one database and the real run another. So every job asks
/// `pacman-conf` first, before anything else is run.
pub(crate) fn check_database_location(runner: &mut dyn Runner) -> Step {
    let output = runner
        .run(&PacmanCommand::DatabasePath, &mut |_| {})
        .map_err(runner_failure)?;
    if output.exit != Some(0) || output.timed_out || output.truncated {
        return Err(failure_of(&output));
    }
    if is_standard_database_path(&output.stdout) {
        Ok(())
    } else {
        Err(ErrorKind::UnsupportedDatabaseLocation(Details::from_raw(
            &format!("DBPath = {}", output.stdout.trim_end()),
        )))
    }
}

/// A plain install while updates are pending would be a partial upgrade (golden rule 4). Updates held back by
/// `IgnorePkg` do not count: a full update would not install them either.
fn check_nothing_pending(runner: &mut dyn Runner) -> Step {
    let updates = pending_of(runner, PacmanCommand::PendingUpdates)?;
    match install_decision(&updates) {
        InstallDecision::Allowed { .. } => Ok(()),
        InstallDecision::MustUpdateSystem { .. } => Err(ErrorKind::SystemOutOfDate),
    }
}

/// The updates a `-Qu` command lists, or why they cannot be known.
fn pending_of(
    runner: &mut dyn Runner,
    command: PacmanCommand,
) -> Result<Vec<PendingUpdate>, ErrorKind> {
    let output = runner.run(&command, &mut |_| {}).map_err(runner_failure)?;
    // `pacman -Qu` exits 1 when there is nothing to list, and also for most errors: an "error:" line on stderr decides
    // (a warning, for example about a database that was never synced, does not).
    let has_error_line = output.stderr.lines().any(|line| line.starts_with("error:"));
    let usable = match output.exit {
        Some(0) => true,
        Some(1) => !has_error_line,
        _ => false,
    };
    if output.timed_out || output.truncated || !usable {
        return Err(failure_of(&output));
    }
    parse_qu(&output.stdout).map_err(|_| stop(StopReason::UpdatesListUnreadable))
}

/// The dry run must give exactly the list the user confirmed (T-09). Returns the bytes it says are still to download
/// (decision 0019): only the watch reads that number, never a decision.
fn dry_run(
    runner: &mut dyn Runner,
    command: PacmanCommand,
    confirmed: &[TransactionItem],
) -> Result<u64, ErrorKind> {
    let found = print_of(runner, command)?;
    if same_transaction(confirmed, &found.items) {
        Ok(found.download_total)
    } else {
        Err(ErrorKind::TransactionChanged)
    }
}

/// The list a dry run prints, or why there is none.
fn print_of(runner: &mut dyn Runner, command: PacmanCommand) -> Result<Printed, ErrorKind> {
    let output = runner.run(&command, &mut |_| {}).map_err(runner_failure)?;
    if output.timed_out {
        return Err(failure_of(&output));
    }
    if output.truncated {
        return Err(stop(StopReason::OutputTooLong));
    }
    if output.exit != Some(0) {
        // A target that is no longer in the repositories means the lists changed since the user looked.
        if output
            .stderr
            .lines()
            .any(|line| line.starts_with("error: target not found: "))
        {
            return Err(ErrorKind::TransactionChanged);
        }
        return Err(failure_of(&output));
    }
    parse_print_sized(&output.stdout).map_err(|_| stop(StopReason::DryRunUnreadable))
}

/// The package a request names for a dependency must provide it. (That pacman has no question left is judged by
/// `check_install`.)
fn check_answers(runner: &mut dyn Runner, install: &Install) -> Step {
    if install.providers.is_empty() {
        return Ok(());
    }
    let details = read_details(runner, &install.transaction, PacmanCommand::PackageDetails)?;
    for answer in &install.providers {
        let chosen = listed_ref(&answer.chosen.repo, &answer.chosen.name);
        let provides = details
            .get(&chosen)
            .is_some_and(|d| d.provides.iter().any(|p| p.name == answer.dependency));
        if !provides {
            return Err(ErrorKind::ProviderNotChosen);
        }
    }
    Ok(())
}

/// Golden rule 10 for an install (WBS 6.20): pacman itself, given the names the request names and no answers, must
/// have no provider question. It is asked in a new folder of the check's own, whose `sync/` and `local` are links to
/// pacman's real ones (WBS 6.22), so the real `db.lck` is never taken by a check (golden rule 9) and nothing an update
/// or an earlier check left in the shared private folder is in its way. The real run follows on the real lists, like
/// the dry run before it.
fn check_install(
    runner: &mut dyn Runner,
    names: Vec<PackageRef>,
    confirmed: &[TransactionItem],
) -> Step {
    ask_in_folder(runner, names, confirmed)
}

/// Runs the check of an install in a new folder of its own, whose cache must still be empty afterwards.
fn ask_in_folder(
    runner: &mut dyn Runner,
    names: Vec<PackageRef>,
    confirmed: &[TransactionItem],
) -> Step {
    // Whatever goes wrong with the check's own folder says the same words (review 6.22 R-01): it is new every time, so
    // trying again is the first advice.
    let folder_words = |_: ListsError| lists_failure(ListsError::CheckCache);
    let made: CheckFolder = runner.make_check_folder().map_err(folder_words)?;
    let output = runner.run(&PacmanCommand::CheckInstall(names, made), &mut |_| {});
    // Looked at however pacman ended.
    let cache = runner.judge_check_folder(made);
    let output = output.map_err(runner_failure)?;
    cache.map_err(folder_words)?;
    judge_answers(&output, confirmed)
}

/// Runs a check with an empty cache folder of its own, which must still be empty afterwards.
fn ask_pacman(
    runner: &mut dyn Runner,
    command: impl FnOnce(CheckCache) -> PacmanCommand,
    confirmed: &[TransactionItem],
) -> Step {
    let made = runner.make_check_cache().map_err(lists_failure)?;
    let output = runner.run(&command(made), &mut |_| {});
    // Looked at and removed however pacman ended.
    let cache = runner.judge_check_cache(made);
    let output = output.map_err(runner_failure)?;
    cache.map_err(lists_failure)?;
    judge_answers(&output, confirmed)
}

/// The check passed only if `judge_check` (shared with the app) finds it clear, and the packages it lists are exactly
/// the confirmed ones. A check with another list did not look at what the real run will do.
fn judge_answers(output: &RunOutput, confirmed: &[TransactionItem]) -> Step {
    let unrecognised = |line: &str| {
        // The line that stopped it comes first: the details are cut to a size.
        ErrorKind::UnrecognisedOutput(Details::from_raw(&format!(
            "{line}\n{}\n{}",
            output.stderr, output.stdout
        )))
    };
    match judge_check(
        &output.stdout,
        &output.stderr,
        output.exit,
        output.timed_out,
        output.truncated,
    ) {
        CheckVerdict::Cut => Err(stop(StopReason::OutputTooLong)),
        CheckVerdict::Unfinished => Err(failure_of(output)),
        CheckVerdict::Unrecognised(line) => Err(unrecognised(&line)),
        CheckVerdict::Questions(_) => Err(ErrorKind::ProviderNotChosen),
        CheckVerdict::Clear(packages) if !same_packages(confirmed, &packages) => {
            Err(ErrorKind::TransactionChanged)
        }
        CheckVerdict::Clear(_) => Ok(()),
    }
}

fn listed_ref(repo: &str, name: &str) -> ListedRef {
    ListedRef {
        repo: repo.to_string(),
        name: name.to_string(),
    }
}

/// `pacman -Si` of every package of the confirmed list (`command` says from which lists). Each one must be there, at
/// the confirmed version: another version means the package lists changed since the dry run.
fn read_details(
    runner: &mut dyn Runner,
    confirmed: &[TransactionItem],
    command: fn(Vec<PackageRef>) -> PacmanCommand,
) -> Result<HashMap<ListedRef, PackageDetails>, ErrorKind> {
    let unreadable = || stop(StopReason::DetailsUnreadable);
    let command = command(
        confirmed
            .iter()
            .map(|item| PackageRef {
                repo: item.repo.clone(),
                name: item.name.clone(),
            })
            .collect(),
    );
    let output = runner.run(&command, &mut |_| {}).map_err(runner_failure)?;
    if output.truncated {
        return Err(unreadable());
    }
    if output.timed_out || output.exit != Some(0) {
        return Err(failure_of(&output));
    }
    let details: HashMap<ListedRef, PackageDetails> = parse_si(&output.stdout)
        .map_err(|_| unreadable())?
        .into_iter()
        .map(|d| (listed_ref(&d.repo, &d.name), d))
        .collect();
    for item in confirmed {
        let found = details
            .get(&listed_ref(&item.repo, &item.name))
            .ok_or_else(unreadable)?;
        if found.version != item.version {
            return Err(ErrorKind::TransactionChanged);
        }
    }
    Ok(details)
}

/// What the real run is: the command, the confirmed list, the providers the user chose, and how many bytes the last
/// dry run said are still to download (decision 0019).
struct RealRun<'a> {
    command: PacmanCommand,
    transaction: &'a [TransactionItem],
    providers: &'a [PackageRef],
    download_total: u64,
}

/// The real transaction between two `pacman -Q` lists, then `-D --asdeps` for the chosen providers that were not
/// installed, then the comparison of the lists.
fn real_run_and_after(
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
    tracker: &mut ProgressTracker,
    run: &RealRun<'_>,
    not_shown: &mut u32,
) -> (Step, Counts) {
    let RealRun {
        command: real,
        transaction,
        providers,
        download_total,
    } = run;
    // Asked before pacman starts, so that only a download folder that appears from now on is read; and before the list
    // below, so that nothing new runs between that baseline and the real run (review 6.17 R-05).
    let packages = package_watch(runner, transaction, *download_total);

    // What is installed right before the real run. It tells which chosen providers are already there (only the others
    // may be marked as dependencies afterwards: marking one the user installed by hand would hide it from their own
    // list) and is the baseline for "did anything disappear?".
    let before = read_installed_list(runner);
    let to_mark: Vec<PackageRef> = match &before {
        Some(list) => {
            let installed = installed_names(list);
            providers
                .iter()
                .filter(|provider| !installed.contains(&provider.name))
                .cloned()
                .collect()
        }
        // Cannot tell: mark nothing (cosmetic) rather than demote a package.
        None => Vec::new(),
    };

    let mut relay = Relay::new(tracker, packages, not_shown);
    let ran = runner.run_watched(real, &mut |seen| relay.seen(seen, on_event));
    relay.finish(on_event);
    let output = match ran {
        Ok(output) => output,
        // pacman could not be started: there is nothing to compare afterwards. An I/O error while watching it is
        // different (R-04): pacman may have run, so the check is Skipped and the journal says so.
        Err(error) => {
            let mut counts = Counts::default();
            if matches!(error, RunnerError::Io) {
                skipped(on_event, &mut counts);
            }
            return (Err(runner_failure(error)), counts);
        }
    };

    let mut stopped: Option<ErrorKind> = None;
    if output.exit != Some(0) || output.timed_out {
        stopped = Some(failure_of(&output));
    } else if !to_mark.is_empty() {
        let mut relay = Relay::new(tracker, None, not_shown);
        let mark = PacmanCommand::MarkAsDeps(to_mark);
        let marked = runner.run_watched(&mark, &mut |seen| relay.seen(seen, on_event));
        relay.finish(on_event);
        match marked {
            Ok(marked) if marked.exit == Some(0) && !marked.timed_out => {}
            Ok(marked) => stopped = Some(failure_of(&marked)),
            Err(error) => stopped = Some(runner_failure(error)),
        }
    }

    let after = read_installed_list(runner);
    let counts = compare_lists(on_event, transaction, before.as_deref(), after.as_deref());
    (stopped.map_or(Ok(()), Err), counts)
}

/// `pacman -Q`: every installed package. The text is returned only if the list is complete: exit 0, not cut off, no
/// timeout. With no names `pacman -Q` exits 1 only on an error and still prints what it could read, and a cut list would
/// look like removals, so exit 1 is not trusted.
pub(crate) fn read_installed_list(runner: &mut dyn Runner) -> Option<String> {
    let output = runner
        .run(&PacmanCommand::ListInstalled, &mut |_| {})
        .ok()?;
    // R-02: exit 0 can hide a skipped, damaged entry (libalpm says so on stderr), and a list with no package at all
    // cannot be a complete one.
    let has_error_line = output.stderr.lines().any(|line| line.starts_with("error:"));
    let complete = output.exit == Some(0)
        && !output.timed_out
        && !output.truncated
        && !has_error_line
        && !installed_names(&output.stdout).is_empty();
    if complete { Some(output.stdout) } else { None }
}

/// After every real run, from the two lists: how many confirmed items are not installed at the confirmed version (a
/// declined replacement, a change by another package manager), and how many installed packages disappeared (nothing in
/// the request removes anything, so that is a tripwire). Each count above zero goes out as a notice, count only. If a
/// list could not be read the thing it feeds is not reported and, for removals, the check is marked Skipped, so a check
/// that did not run is never mistaken for a clean pass.
fn compare_lists(
    on_event: &mut dyn FnMut(Event),
    transaction: &[TransactionItem],
    before: Option<&str>,
    after: Option<&str>,
) -> Counts {
    let mut counts = Counts::default();
    if let Some(after) = after {
        let missing = count_not_installed(transaction, after);
        if missing > 0 {
            on_event(Event::Notice(Notice::PackagesNotInstalled(missing)));
            counts.not_installed = missing;
        }
    }
    match (before, after) {
        (Some(before), Some(after)) => {
            counts.removal_check = RemovalCheck::Done;
            let removed = u32::try_from(removed_names(before, after).len()).unwrap_or(u32::MAX);
            if removed > 0 {
                on_event(Event::Notice(Notice::PackagesRemoved(removed)));
                counts.removed = removed;
            }
        }
        _ => skipped(on_event, &mut counts),
    }
    counts
}

/// Which part of the work starts now (WBS 6.17). Advisory, like progress.
pub(crate) fn starting(on_event: &mut dyn FnMut(Event), part: Starting) {
    on_event(Event::Step(part));
}

/// A look at the downloads of the real run, if pacman's cache folder can be told. Anything that goes wrong here means
/// no download figures and nothing else: the job does not depend on it.
fn package_watch(
    runner: &mut dyn Runner,
    transaction: &[TransactionItem],
    download_total: u64,
) -> Option<Sample> {
    let output = runner.run(&PacmanCommand::CacheFolders, &mut |_| {}).ok()?;
    if output.exit != Some(0) || output.timed_out || output.truncated {
        return None;
    }
    let folders = parse_cache_folders(&output.stdout)?;
    runner.watch_packages(&folders, transaction, download_total)
}

/// What the user asked for, then the providers they chose: the order pacman is given.
fn names_of(install: &Install) -> Vec<PackageRef> {
    let mut names = install.targets.clone();
    names.extend(providers_of(install));
    names
}

fn providers_of(install: &Install) -> Vec<PackageRef> {
    install
        .providers
        .iter()
        .map(|answer| answer.chosen.clone())
        .collect()
}

pub(crate) fn total_of(lines: usize) -> u32 {
    u32::try_from(lines).unwrap_or(u32::MAX)
}

/// Why a pacman run that did not succeed stopped. A held lock has its own answer. pacman's own words (stderr, cleaned
/// and capped by `Details`) are `PacmanFailed`; a run that ended without any is a code of ours (WBS 6.7a), never a
/// sentence made to look like pacman's.
pub(crate) fn failure_of(output: &RunOutput) -> ErrorKind {
    if output.timed_out {
        return stop(StopReason::TimedOut);
    }
    if is_lock_failure(&output.stderr) {
        return ErrorKind::DatabaseLocked;
    }
    if output.stderr.trim().is_empty() {
        return match output.exit {
            Some(code) => stop(StopReason::SilentExit(
                u8::try_from(code).unwrap_or(u8::MAX),
            )),
            None => stop(StopReason::KilledBySignal),
        };
    }
    ErrorKind::PacmanFailed(Details::from_raw(&output.stderr))
}

/// One of the helper's own stops, as the code the app words.
pub(crate) fn stop(reason: StopReason) -> ErrorKind {
    ErrorKind::HelperStopped(reason)
}

/// The private lock is there, so the private sync did not start. Only an update looks (an install checks in a folder of
/// its own, WBS 6.22). While a helper holds the private folder (`lists.rs`, an `flock`), another helper syncing right now
/// is refused earlier as `Busy`, so a lock found here can only come from a killed sync; a restart clears it (the folder is
/// on tmpfs). The app says so.
fn private_lock_left() -> ErrorKind {
    stop(StopReason::PrivateLockLeft)
}

/// Why the private copy could not be prepared or moved in; a held real lock is the usual one.
fn lists_failure(error: ListsError) -> ErrorKind {
    match error {
        ListsError::Locked => ErrorKind::DatabaseLocked,
        ListsError::FolderUnusable => stop(StopReason::ListsFolderUnusable),
        ListsError::StoppedSigning => stop(StopReason::RepositoryStoppedSigning),
        ListsError::BadFile => stop(StopReason::ListUntrusted),
        // Another helper holds the private folder: the same "wait until it is done" as a held pacman lock.
        ListsError::Busy => ErrorKind::DatabaseLocked,
        ListsError::Io => stop(StopReason::ListsNotCopied),
        ListsError::CheckCache => stop(StopReason::CheckFolderUnexpected),
    }
}

/// The work folder could not be used, so no job was started.
pub fn work_folder_unusable() -> ErrorKind {
    stop(StopReason::WorkFolderUnusable)
}

/// The job folder or its lock could not be used (decision 0013), so no job was started.
pub fn job_folder_unusable() -> ErrorKind {
    stop(StopReason::JobFolderUnusable)
}

/// The helper could not run pacman at all.
pub(crate) fn runner_failure(error: RunnerError) -> ErrorKind {
    stop(match error {
        RunnerError::Args(_) => StopReason::CommandNotBuilt,
        RunnerError::WorkDir(_) => StopReason::WorkFolderUnusable,
        RunnerError::Spawn => StopReason::PacmanNotStarted,
        RunnerError::Io => StopReason::OutputNotRead,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pacman_args::PacmanCommand;
    use crate::runner::{RunOutput, RunnerError};
    use crate::testing::{CACHE, FOLDER, Fake, ok, out};
    use crate::workdir::WorkDirError;

    /// The helper's own stop as a final result (WBS 6.7a).
    fn stopped(reason: StopReason) -> Outcome {
        Outcome::Error(ErrorKind::HelperStopped(reason))
    }
    use tidewise_helper_protocol::{
        Activity, Details, Downgrade, Notice, PackageRef, Phase, ProviderChoice, Step, StopReason,
        TransactionItem, parse_request,
    };

    const INSTALL: &str = include_str!("../../../tests/fixtures/helper-protocol/install.json");
    const UPDATE: &str = include_str!("../../../tests/fixtures/helper-protocol/update-system.json");
    const BOTH: &str =
        include_str!("../../../tests/fixtures/helper-protocol/update-system-and-install.json");

    const QU_SAMPLE: &str = include_str!("../../../tests/fixtures/pacman/qu-sample.txt");
    const QU_IGNORED: &str = include_str!("../../../tests/fixtures/pacman/qu-ignored.txt");
    const REAL_INSTALL_OUT: &str =
        include_str!("../../../tests/fixtures/helper-jobs/real-install-two.out");
    const SYNC_OUT: &str = include_str!("../../../tests/fixtures/helper-jobs/sync-ok.out");
    const CONFLICT_OUT: &str = include_str!("../../../tests/fixtures/helper-jobs/conflict.out");
    const CONFLICT_ERR: &str = include_str!("../../../tests/fixtures/helper-jobs/conflict.err");
    const LOCK_ERR: &str = include_str!("../../../tests/fixtures/helper-jobs/lock-install.err");
    const LOCK_SYNC_ERR: &str = include_str!("../../../tests/fixtures/helper-jobs/lock-sync.err");
    const NOT_FOUND_ERR: &str =
        include_str!("../../../tests/fixtures/helper-jobs/print-not-found.err");
    const CHECK_NONE: (&str, &str) = (
        include_str!("../../../tests/fixtures/pacman-check/check-no-question.out"),
        include_str!("../../../tests/fixtures/pacman-check/check-no-question.err"),
    );
    const CHECK_QUESTION: (&str, &str) = (
        include_str!("../../../tests/fixtures/pacman-check/check-one-question.out"),
        include_str!("../../../tests/fixtures/pacman-check/check-one-question.err"),
    );
    const CHECK_REPLACE: (&str, &str) = (
        include_str!("../../../tests/fixtures/pacman-check/update-question-replace.out"),
        include_str!("../../../tests/fixtures/pacman-check/update-question-replace.err"),
    );
    const ASDEPS_MISSING_ERR: &str =
        include_str!("../../../tests/fixtures/helper-jobs/asdeps-missing.err");

    fn request(text: &str) -> Request {
        parse_request(text.as_bytes()).unwrap()
    }

    fn transaction_of(request: &Request) -> Vec<TransactionItem> {
        match &request.action {
            Action::Install(install) | Action::UpdateSystemAndInstall(install) => {
                install.transaction.clone()
            }
            Action::UpdateSystem(update) => update.transaction.clone(),
            Action::Remove(_) | Action::CleanPackageCache(_) | Action::TrimJournal(_) => {
                panic!("no repository lines")
            }
        }
    }

    fn print_text(items: &[TransactionItem]) -> String {
        print_text_sized(items, 1024)
    }

    /// The dry run's lines with `size` bytes still to download for each.
    fn print_text_sized(items: &[TransactionItem], size: u64) -> String {
        items
            .iter()
            .map(|i| format!("{}/{} {} {size}\n", i.repo, i.name, i.version))
            .collect()
    }

    fn installed_text(items: &[TransactionItem]) -> String {
        // Every real system has pacman in its list, and an empty list is never taken as a complete one (R-02).
        std::iter::once("pacman 7.1.0-1\n".to_string())
            .chain(items.iter().map(|i| format!("{} {}\n", i.name, i.version)))
            .collect()
    }

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    /// Targets first, then the chosen providers (the order the helper must use).
    fn names_of(install: &Install) -> Vec<PackageRef> {
        let mut names = install.targets.clone();
        names.extend(install.providers.iter().map(|answer| answer.chosen.clone()));
        names
    }

    fn the_install(request: &Request) -> Install {
        match &request.action {
            Action::Install(install) | Action::UpdateSystemAndInstall(install) => install.clone(),
            Action::UpdateSystem(_)
            | Action::Remove(_)
            | Action::CleanPackageCache(_)
            | Action::TrimJournal(_) => {
                panic!("not an install")
            }
        }
    }

    fn go_full(request: &Request, fake: &mut Fake) -> (JobResult, Vec<Event>) {
        let mut events = Vec::new();
        let result = run_job(request, fake, &mut |event| events.push(event));
        (result, events)
    }

    fn go(request: &Request, fake: &mut Fake) -> (Outcome, Vec<Event>) {
        let (result, events) = go_full(request, fake);
        (result.outcome, events)
    }

    fn notices(events: &[Event]) -> Vec<Notice> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Notice(notice) => Some(*notice),
                _ => None,
            })
            .collect()
    }

    /// One `pacman -Si` record with what the provider check reads filled in.
    fn record(item: &TransactionItem, provides: &str, depends: &str) -> String {
        format!(
            "Repository      : {}\nName            : {}\nVersion         : {}\nDescription     : test\n\
             Architecture    : any\nURL             : https://example.invalid\nLicenses        : GPL\n\
             Groups          : None\nProvides        : {provides}\nDepends On      : {depends}\n\
             Optional Deps   : None\nConflicts With  : None\nReplaces        : None\n\
             Download Size   : 1.00 KiB\nInstalled Size  : 1.00 KiB\nPackager        : x\n\
             Build Date      : x\nValidated By    : None\n\n",
            item.repo, item.name, item.version
        )
    }

    /// `-Si` of the `INSTALL` list: dbeaver needs `java-runtime`, which `jre-openjdk` (the chosen one) provides.
    fn si_text(items: &[TransactionItem]) -> String {
        items
            .iter()
            .map(|item| match item.name.as_str() {
                "jre-openjdk" => record(item, "java-runtime=25", "None"),
                "dbeaver-jdbc" => record(item, "a-jdbc", "None"),
                "dbeaver" => record(item, "None", "java-runtime>=21  dbeaver-jdbc"),
                _ => record(item, "None", "None"),
            })
            .collect()
    }

    /// pacman's check of the transaction: it stops at its download question, so it exits 1.
    fn checks((stdout, stderr): (&str, &str)) -> Result<RunOutput, RunnerError> {
        out(1, stdout, stderr)
    }

    /// pacman's `VerbosePkgLists` table of these packages, as a download-only run prints it.
    fn table(items: &[TransactionItem]) -> String {
        let rows: String = items
            .iter()
            .map(|i| format!("{}/{}  {}  0.00 MiB  0.00 MiB\n", i.repo, i.name, i.version))
            .collect();
        format!(
            "resolving dependencies...\n\nPackage ({})  New Version  Net Change  Download Size\n\n{rows}\n\
             Total Download Size:  0.00 MiB\n\n",
            items.len()
        )
    }

    /// The one-line form of the same list.
    fn one_line(items: &[TransactionItem]) -> String {
        let words: Vec<String> = items
            .iter()
            .map(|i| format!("{}-{}", i.name, i.version))
            .collect();
        format!(
            "resolving dependencies...\n\nPackages ({}) {}\n\n",
            items.len(),
            words.join("  ")
        )
    }

    /// A check with nothing to ask whose output is `stdout`.
    fn listing(stdout: &str) -> Result<RunOutput, RunnerError> {
        out(1, stdout, ":: Proceed with download? [Y/n] ")
    }

    /// A check that passes: no question, and exactly the confirmed list of `text`'s request.
    fn passes(text: &str) -> Result<RunOutput, RunnerError> {
        listing(&table(&transaction_of(&request(text))))
    }

    /// What an install with chosen providers reads after the dry run: the installed list (for downgrades), the
    /// details of the confirmed list, then pacman's own check.
    fn check_steps(request: &Request) -> [Result<RunOutput, RunnerError>; 3] {
        [
            ok("pacman 7.1.0-1\n"),
            ok(&si_text(&transaction_of(request))),
            passes(INSTALL),
        ]
    }

    /// Puts the provider check's two answers into an install script, after `-Qu` and the dry run.
    fn with_check(request: &Request, mut script: Vec<Result<RunOutput, RunnerError>>) -> Fake {
        script.splice(2..2, check_steps(request));
        Fake::new(script)
    }

    /// The five answers of a clean install of `INSTALL` (before the provider check's two).
    fn clean_install_script(request: &Request) -> Vec<Result<RunOutput, RunnerError>> {
        let items = transaction_of(request);
        let [installed, details, check] = check_steps(request);
        vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            installed,
            details,
            check,
            ok("pacman 7.1.0-1\n"), // the providers are not installed yet
            ok(REAL_INSTALL_OUT),
            ok(""),
            ok(&installed_text(&items)),
        ]
    }

    /// `PackageDetails` of the confirmed list, as the helper asks for it.
    fn details_command(request: &Request) -> PacmanCommand {
        PacmanCommand::PackageDetails(
            transaction_of(request)
                .iter()
                .map(|item| pkg(&item.repo, &item.name))
                .collect(),
        )
    }

    // ---- install ------------------------------------------------------------------------------------------

    #[test]
    fn a_clean_install_runs_its_commands_in_order_and_ends_ok() {
        let request = request(INSTALL);
        let install = the_install(&request);
        let mut fake = Fake::new(clean_install_script(&request));
        let (outcome, events) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Ok);
        assert_eq!(
            fake.ran,
            vec![
                PacmanCommand::PendingUpdates,
                PacmanCommand::DryRunInstall(names_of(&install)),
                PacmanCommand::ListInstalled,
                details_command(&request),
                PacmanCommand::CheckInstall(names_of(&install), FOLDER),
                PacmanCommand::ListInstalled,
                PacmanCommand::RealInstall(names_of(&install)),
                PacmanCommand::MarkAsDeps(vec![pkg("extra", "jre-openjdk")]),
                PacmanCommand::ListInstalled,
            ]
        );
        assert_eq!(notices(&events), vec![]);
    }

    #[test]
    fn the_targets_come_before_the_chosen_providers() {
        let request = request(INSTALL);
        let mut fake = Fake::new(clean_install_script(&request));
        go(&request, &mut fake);
        let PacmanCommand::RealInstall(names) = &fake.ran[6] else {
            panic!("seventh command is not the real install");
        };
        assert_eq!(
            names,
            &vec![pkg("extra", "dbeaver"), pkg("extra", "jre-openjdk")]
        );
    }

    #[test]
    fn progress_follows_the_real_output_and_counts_against_the_confirmed_total() {
        let request = request(INSTALL);
        let mut fake = Fake::new(clean_install_script(&request));
        let (_, events) = go(&request, &mut fake);
        let progress: Vec<(Phase, u32, u32)> = events
            .iter()
            .filter_map(|event| match event {
                Event::Progress(p) => Some((p.phase, p.current, p.total)),
                _ => None,
            })
            .collect();
        assert_eq!(progress.first(), Some(&(Phase::Checking, 0, 5)));
        assert_eq!(progress.last(), Some(&(Phase::Hooks, 0, 5)));
        assert!(
            progress
                .iter()
                .all(|(_, current, total)| *total == 5 && current <= total)
        );
    }

    #[test]
    fn a_held_lock_ends_the_job_before_any_command_runs() {
        for text in [INSTALL, UPDATE] {
            let request = request(text);
            let mut fake = Fake::new(vec![]);
            fake.lock = true;
            let (outcome, events) = go(&request, &mut fake);
            assert_eq!(outcome, Outcome::Error(ErrorKind::DatabaseLocked));
            assert!(fake.ran.is_empty(), "{:?}", fake.ran);
            assert!(events.is_empty());
        }
    }

    /// Decision 0010: the protocol still knows "update system and install", the helper refuses it before anything:
    /// no pacman command, no private folder, no list touched. Even a held lock is not looked at.
    #[test]
    fn update_and_install_is_refused_before_anything_runs() {
        let request = request(BOTH);
        for locked in [false, true] {
            let mut fake = Fake::new(vec![]);
            fake.lock = locked;
            let (result, events) = go_full(&request, &mut fake);
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::ActionNotSupported)
            );
            assert!(fake.ran.is_empty(), "{:?}", fake.ran);
            assert!(events.is_empty());
            assert_eq!((fake.prepared, fake.moved_after), (0, None));
            assert_eq!(result.lists, None);
            assert_eq!(result.removal_check, RemovalCheck::NotRun);
        }
    }

    #[test]
    fn a_pending_update_blocks_a_plain_install_and_nothing_else_runs() {
        let request = request(INSTALL);
        let mut fake = Fake::new(vec![ok(QU_SAMPLE)]);
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Error(ErrorKind::SystemOutOfDate));
        assert_eq!(fake.ran, vec![PacmanCommand::PendingUpdates]);
    }

    #[test]
    fn updates_held_back_by_ignorepkg_do_not_block_an_install() {
        let request = request(INSTALL);
        let only_ignored: String = QU_IGNORED
            .lines()
            .filter(|l| l.ends_with("[ignored]"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(!only_ignored.is_empty());
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                ok(&only_ignored),
                ok(&print_text(&items)),
                ok("pacman 7.1.0-1\n"),
                ok(REAL_INSTALL_OUT),
                ok(""),
                ok(&installed_text(&items)),
            ],
        );
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Ok);
    }

    #[test]
    fn an_unreadable_update_list_is_a_failure_and_nothing_else_runs() {
        let request = request(INSTALL);
        for stdout in ["garbage line\n", "7zip 1 -> \n"] {
            let mut fake = Fake::new(vec![ok(stdout)]);
            let (outcome, _) = go(&request, &mut fake);
            assert_eq!(outcome, stopped(StopReason::UpdatesListUnreadable));
            assert_eq!(fake.ran, vec![PacmanCommand::PendingUpdates]);
        }
        let mut broken = Fake::new(vec![out(2, "", "error: whatever\n")]);
        let (outcome, _) = go(&request, &mut broken);
        assert!(matches!(
            outcome,
            Outcome::Error(ErrorKind::PacmanFailed(_))
        ));
    }

    #[test]
    fn an_update_list_that_failed_with_exit_1_is_a_failure_not_no_updates() {
        // `pacman -Qu` exits 1 for "nothing to list" and also for errors; an error line decides (review R-03).
        let request = request(INSTALL);
        for stderr in [
            "error: failed to read the database\n",
            "warning: x\nerror: y\n",
        ] {
            let mut fake = Fake::new(vec![out(1, "", stderr)]);
            let (outcome, _) = go(&request, &mut fake);
            assert!(
                matches!(outcome, Outcome::Error(ErrorKind::PacmanFailed(_))),
                "{stderr}: {outcome:?}"
            );
            assert_eq!(fake.ran, vec![PacmanCommand::PendingUpdates], "{stderr}");
        }
    }

    #[test]
    fn exit_1_with_only_warnings_still_means_nothing_pending() {
        let request = request(INSTALL);
        let mut script = clean_install_script(&request);
        script[0] = out(
            1,
            "",
            "warning: database file for 'extra' does not exist (use '-Sy' to download)\n",
        );
        let mut fake = Fake::new(script);
        assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
    }

    #[test]
    fn a_dry_run_that_differs_is_a_changed_transaction_and_nothing_real_runs() {
        let request = request(INSTALL);
        let mut items = transaction_of(&request);
        items[4].version = "25.2.2-1".to_string();
        let mut fake = Fake::new(vec![out(1, "", ""), ok(&print_text(&items))]);
        let (outcome, events) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Error(ErrorKind::TransactionChanged));
        assert_eq!(fake.ran.len(), 2);
        assert!(matches!(fake.ran[1], PacmanCommand::DryRunInstall(_)));
        assert!(matches!(
            events.as_slice(),
            [Event::Progress(p), Event::Step(Step::ReadingDetails)] if p.phase == Phase::Checking
        ));
    }

    #[test]
    fn the_same_lines_in_another_order_are_the_same_transaction() {
        let request = request(INSTALL);
        let mut items = transaction_of(&request);
        items.reverse();
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok("pacman 7.1.0-1\n"),
                ok(REAL_INSTALL_OUT),
                ok(""),
                ok(&installed_text(&items)),
            ],
        );
        assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
    }

    #[test]
    fn a_target_that_is_gone_from_the_repositories_is_a_changed_transaction() {
        let request = request(INSTALL);
        let mut fake = Fake::new(vec![out(1, "", ""), out(1, "", NOT_FOUND_ERR)]);
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Error(ErrorKind::TransactionChanged));
        assert_eq!(fake.ran.len(), 2);
    }

    #[test]
    fn other_dry_run_failures_are_pacman_failed_and_nothing_real_runs() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let good = print_text(&items);
        let timed_out = Ok(RunOutput {
            exit: None,
            stdout: good.clone(),
            stderr: String::new(),
            timed_out: true,
            truncated: false,
        });
        let truncated = Ok(RunOutput {
            exit: Some(0),
            stdout: good,
            stderr: String::new(),
            truncated: true,
            timed_out: false,
        });
        for (dry, stop) in [
            (out(1, "", "error: something else\n"), None),
            (
                out(0, "not a transaction line\n", ""),
                Some(StopReason::DryRunUnreadable),
            ),
            (timed_out, Some(StopReason::TimedOut)),
            (truncated, Some(StopReason::OutputTooLong)),
            (Err(RunnerError::Spawn), Some(StopReason::PacmanNotStarted)),
        ] {
            let mut fake = Fake::new(vec![out(1, "", ""), dry]);
            let (outcome, _) = go(&request, &mut fake);
            match stop {
                // pacman's own words stay pacman's own words.
                None => assert!(
                    matches!(outcome, Outcome::Error(ErrorKind::PacmanFailed(_))),
                    "{outcome:?}"
                ),
                Some(reason) => assert_eq!(outcome, stopped(reason)),
            }
            assert_eq!(fake.ran.len(), 2, "{:?}", fake.ran);
        }
    }

    #[test]
    fn a_conflict_aborts_with_pacmans_words_and_the_post_check_counts_the_list() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok("pacman 7.1.0-1\n"),
                out(1, CONFLICT_OUT, CONFLICT_ERR),
                ok("pacman 7.1.0-1\n"),
            ],
        );
        let (outcome, events) = go(&request, &mut fake);
        let Outcome::Error(ErrorKind::PacmanFailed(details)) = outcome else {
            panic!("expected PacmanFailed, got {outcome:?}");
        };
        assert!(
            details
                .as_str()
                .contains("unresolvable package conflicts detected")
        );
        // No -D after a failed install; the post-check ran and found nothing installed.
        assert!(
            !fake
                .ran
                .iter()
                .any(|c| matches!(c, PacmanCommand::MarkAsDeps(_)))
        );
        assert!(matches!(
            fake.ran.last(),
            Some(PacmanCommand::ListInstalled)
        ));
        assert_eq!(notices(&events), vec![Notice::PackagesNotInstalled(5)]);
    }

    #[test]
    fn a_lock_taken_in_the_meantime_is_database_locked_without_pacmans_advice() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok(""),
                out(1, "", LOCK_ERR),
                ok(""),
            ],
        );
        let (outcome, _) = go(&request, &mut fake);
        // The lock text is a fixed one: pacman's "you can remove db.lck" never reaches the user (golden rule 9).
        assert_eq!(outcome, Outcome::Error(ErrorKind::DatabaseLocked));
    }

    #[test]
    fn marking_providers_as_dependencies_that_fails_is_reported_and_the_post_check_still_runs() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok("pacman 7.1.0-1\n"),
                ok(REAL_INSTALL_OUT),
                out(1, "", ASDEPS_MISSING_ERR),
                ok(&installed_text(&items)),
            ],
        );
        let (outcome, events) = go(&request, &mut fake);
        let Outcome::Error(ErrorKind::PacmanFailed(details)) = outcome else {
            panic!("expected PacmanFailed, got {outcome:?}");
        };
        assert!(details.as_str().contains("could not set install reason"));
        assert!(matches!(
            fake.ran.last(),
            Some(PacmanCommand::ListInstalled)
        ));
        assert_eq!(notices(&events), vec![]);
    }

    #[test]
    fn a_provider_the_user_already_has_is_not_marked_as_a_dependency() {
        // Review R-02: marking an explicitly installed package as a dependency would hide it from the user's own list.
        let request = request(INSTALL);
        let install = the_install(&request);
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok("jre-openjdk 25.0.1.u8-1\n"), // the chosen provider is already installed
                ok(REAL_INSTALL_OUT),
                ok(&installed_text(&items)),
            ],
        );
        assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
        assert_eq!(
            fake.ran,
            vec![
                PacmanCommand::PendingUpdates,
                PacmanCommand::DryRunInstall(names_of(&install)),
                PacmanCommand::ListInstalled,
                details_command(&request),
                PacmanCommand::CheckInstall(names_of(&install), FOLDER),
                PacmanCommand::ListInstalled,
                PacmanCommand::RealInstall(names_of(&install)),
                PacmanCommand::ListInstalled,
            ]
        );
    }

    #[test]
    fn only_the_providers_that_were_not_installed_are_marked() {
        let mut request = request(INSTALL);
        if let Action::Install(install) = &mut request.action {
            install.providers.push(ProviderChoice {
                dependency: "a-jdbc".to_string(),
                chosen: pkg("extra", "dbeaver-jdbc"),
            });
        }
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok("jre-openjdk 25.0.1.u8-1\n"),
                ok(REAL_INSTALL_OUT),
                ok(""),
                ok(&installed_text(&items)),
            ],
        );
        assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
        assert!(fake.ran.contains(&PacmanCommand::MarkAsDeps(vec![pkg(
            "extra",
            "dbeaver-jdbc"
        )])));
    }

    #[test]
    fn a_provider_check_that_cannot_be_read_marks_nothing_and_the_job_goes_on() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let timed_out = Ok(RunOutput {
            exit: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
            truncated: false,
        });
        for check in [Err(RunnerError::Spawn), out(2, "", "error: x\n"), timed_out] {
            let mut fake = with_check(
                &request,
                vec![
                    out(1, "", ""),
                    ok(&print_text(&items)),
                    check,
                    ok(REAL_INSTALL_OUT),
                    ok(&installed_text(&items)),
                ],
            );
            assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
            assert!(
                !fake
                    .ran
                    .iter()
                    .any(|c| matches!(c, PacmanCommand::MarkAsDeps(_))),
                "{:?}",
                fake.ran
            );
        }
    }

    /// The answers of a clean install, with the lists you choose before and after the real run. `marks_providers` says
    /// whether the helper will run `-D --asdeps` (it does only for a provider that the before-list does not show).
    fn script_with_lists(
        request: &Request,
        before: Result<RunOutput, RunnerError>,
        after: Result<RunOutput, RunnerError>,
        marks_providers: bool,
    ) -> Vec<Result<RunOutput, RunnerError>> {
        let items = transaction_of(request);
        let [installed, details, check] = check_steps(request);
        let mut script = vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            installed,
            details,
            check,
            before,
            ok(REAL_INSTALL_OUT),
        ];
        if marks_providers {
            script.push(ok(""));
        }
        script.push(after);
        script
    }

    #[test]
    fn a_package_that_disappears_during_the_run_is_reported_and_counted() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let before = "old-one 1-1\nold-two 2-1\n".to_string();
        let script = script_with_lists(&request, ok(&before), ok(&installed_text(&items)), true);
        let (result, events) = go_full(&request, &mut Fake::new(script));
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!((result.removed, result.not_installed), (2, 0));
        assert_eq!(result.removal_check, RemovalCheck::Done);
        assert_eq!(notices(&events), vec![Notice::PackagesRemoved(2)]);
    }

    #[test]
    fn nothing_removed_is_a_done_check_without_a_notice() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let script = script_with_lists(
            &request,
            ok("other 1-1\n"),
            ok(&format!("other 1-2\n{}", installed_text(&items))),
            true,
        );
        let (result, events) = go_full(&request, &mut Fake::new(script));
        assert_eq!(
            (result.removed, result.removal_check),
            (0, RemovalCheck::Done)
        );
        assert_eq!(notices(&events), vec![]);
    }

    #[test]
    fn both_notices_come_not_installed_first_then_removed() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut after = installed_text(&items);
        after = after.replace("dbeaver 25.2.1-1\n", "");
        let script = script_with_lists(&request, ok("gone 1-1\n"), ok(&after), true);
        let (result, events) = go_full(&request, &mut Fake::new(script));
        assert_eq!((result.not_installed, result.removed), (1, 1));
        assert_eq!(
            notices(&events),
            vec![Notice::PackagesNotInstalled(1), Notice::PackagesRemoved(1)]
        );
        assert!(matches!(
            events.last(),
            Some(Event::Notice(Notice::PackagesRemoved(1)))
        ));
    }

    #[test]
    fn a_list_that_cannot_be_read_skips_the_check_and_says_so_without_changing_the_outcome() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let timed_out = Ok(RunOutput {
            exit: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
            truncated: false,
        });
        let truncated = Ok(RunOutput {
            exit: Some(0),
            stdout: "a 1-1\n".into(),
            stderr: String::new(),
            timed_out: false,
            truncated: true,
        });
        let unreadable = || {
            vec![
                Err(RunnerError::Spawn),
                out(1, "a 1-1\n", "error: broken entry\n"),
                out(2, "", "error: x\n"),
                timed_out.clone(),
                truncated.clone(),
            ]
        };
        for bad in unreadable() {
            // Before the real run:
            let script =
                script_with_lists(&request, bad.clone(), ok(&installed_text(&items)), false);
            let (result, events) = go_full(&request, &mut Fake::new(script));
            assert_eq!(result.outcome, Outcome::Ok, "{bad:?}");
            assert_eq!(
                (result.removed, result.removal_check),
                (0, RemovalCheck::Skipped),
                "{bad:?}"
            );
            assert_eq!(
                notices(&events),
                vec![Notice::RemovalCheckSkipped],
                "{bad:?}"
            );
            // After it:
            let script =
                script_with_lists(&request, ok(&installed_text(&items)), bad.clone(), false);
            let (result, events) = go_full(&request, &mut Fake::new(script));
            assert_eq!(result.outcome, Outcome::Ok, "{bad:?}");
            assert_eq!(
                (result.removed, result.removal_check),
                (0, RemovalCheck::Skipped),
                "{bad:?}"
            );
            assert_eq!(
                notices(&events),
                vec![Notice::RemovalCheckSkipped],
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_list_that_failed_with_exit_1_is_not_a_partial_answer_to_trust() {
        // `pacman -Q` with no names exits 1 only on an error, and still prints the packages it could read: a cut list
        // would look like removals.
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let partial = out(1, "a 1-1\n", "error: could not read the entry of b\n");
        let script = script_with_lists(&request, ok("a 1-1\nb 2-1\n"), partial, true);
        let (result, events) = go_full(&request, &mut Fake::new(script));
        let _ = items;
        assert_eq!(
            (result.removed, result.removal_check),
            (0, RemovalCheck::Skipped)
        );
        assert_eq!(notices(&events), vec![Notice::RemovalCheckSkipped]);
    }

    #[test]
    fn a_list_with_an_error_line_or_no_packages_is_not_a_clean_list() {
        // R-02: exit 0 is not enough. libalpm skips a damaged entry with a message on stderr, and an empty list on a
        // system that has pacman installed cannot be a complete one.
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let bad_lists = [
            out(
                0,
                "a 1-1\nb 2-1\n",
                "error: could not read the entry of c\n",
            ),
            out(0, "", ""),
        ];
        for bad in bad_lists {
            let script = script_with_lists(&request, ok("a 1-1\nb 2-1\n"), bad.clone(), true);
            let (result, _) = go_full(&request, &mut Fake::new(script));
            assert_eq!(result.removal_check, RemovalCheck::Skipped, "{bad:?}");
            let script =
                script_with_lists(&request, bad.clone(), ok(&installed_text(&items)), false);
            let (result, _) = go_full(&request, &mut Fake::new(script));
            assert_eq!(result.removal_check, RemovalCheck::Skipped, "{bad:?}");
        }
    }

    #[test]
    fn a_real_run_that_failed_to_be_watched_skips_the_check_instead_of_not_running_it() {
        // R-04: after pacman has started, an I/O error means it may have run. NotRun (no journal field) would hide that.
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let script = vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            ok("a 1-1\n"),
            Err(RunnerError::Io),
        ];
        let (result, events) = go_full(&request, &mut with_check(&request, script));
        assert_ne!(result.outcome, Outcome::Ok);
        assert_eq!(result.removal_check, RemovalCheck::Skipped);
        assert_eq!(notices(&events), vec![Notice::RemovalCheckSkipped]);
    }

    #[test]
    fn no_real_run_means_no_removal_check() {
        // A held lock, a pending update, a changed list, and a pacman that could not even be started.
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut locked = Fake::new(vec![]);
        locked.lock = true;
        let scripts: Vec<(Fake, &str)> = vec![
            (locked, "lock"),
            (Fake::new(vec![ok(QU_SAMPLE)]), "pending update"),
            (
                Fake::new(vec![out(1, "", ""), ok("extra/other 1-1\n")]),
                "changed list",
            ),
            (
                with_check(
                    &request,
                    vec![
                        out(1, "", ""),
                        ok(&print_text(&items)),
                        ok(""),
                        Err(RunnerError::Spawn),
                    ],
                ),
                "no pacman",
            ),
        ];
        for (mut fake, what) in scripts {
            let (result, events) = go_full(&request, &mut fake);
            assert_eq!(notices(&events), vec![], "{what}");
            assert_eq!(result.removal_check, RemovalCheck::NotRun, "{what}");
            assert_eq!((result.removed, result.not_installed), (0, 0), "{what}");
        }
    }

    #[test]
    fn a_failed_real_run_is_still_checked_for_removals() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let script = vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            ok("keep 1-1\nlost 1-1\n"),
            out(1, CONFLICT_OUT, CONFLICT_ERR),
            ok("keep 1-1\n"),
        ];
        let (result, events) = go_full(&request, &mut with_check(&request, script));
        assert!(matches!(
            result.outcome,
            Outcome::Error(ErrorKind::PacmanFailed(_))
        ));
        assert_eq!(
            (result.removed, result.removal_check),
            (1, RemovalCheck::Done)
        );
        assert!(notices(&events).contains(&Notice::PackagesRemoved(1)));
    }

    #[test]
    fn without_chosen_providers_there_is_no_dependency_marking() {
        let mut request = request(INSTALL);
        if let Action::Install(install) = &mut request.action {
            let named: Vec<PackageRef> = install.providers.drain(..).map(|a| a.chosen).collect();
            install.targets.extend(named);
        }
        let items = transaction_of(&request);
        let mut fake = Fake::new(vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            ok("pacman 7.1.0-1\n"),
            passes(INSTALL),
            ok("pacman 7.1.0-1\n"),
            ok(REAL_INSTALL_OUT),
            ok(&installed_text(&items)),
        ]);
        assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
        assert!(!fake.ran.contains(&details_command(&request)));
        assert!(
            !fake
                .ran
                .iter()
                .any(|c| matches!(c, PacmanCommand::MarkAsDeps(_)))
        );
    }

    #[test]
    fn items_that_are_not_installed_at_the_confirmed_version_are_counted_in_a_notice() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut installed = installed_text(&items);
        installed = installed.replace("dbeaver 25.2.1-1\n", "dbeaver 25.1.0-1\n");
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok("pacman 7.1.0-1\n"),
                ok(REAL_INSTALL_OUT),
                ok(""),
                ok(&installed),
            ],
        );
        let (outcome, events) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Ok);
        assert_eq!(notices(&events), vec![Notice::PackagesNotInstalled(1)]);
        assert!(
            matches!(events.last(), Some(Event::Notice(_))),
            "the notice comes last"
        );
    }

    #[test]
    fn a_runner_that_cannot_run_is_a_fixed_failure_and_runs_nothing_more() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        for (error, reason) in [
            (RunnerError::Spawn, StopReason::PacmanNotStarted),
            (RunnerError::Io, StopReason::OutputNotRead),
            (
                RunnerError::WorkDir(WorkDirError::WrongMode),
                StopReason::WorkFolderUnusable,
            ),
        ] {
            let mut fake = with_check(
                &request,
                vec![out(1, "", ""), ok(&print_text(&items)), ok(""), Err(error)],
            );
            let (outcome, events) = go(&request, &mut fake);
            assert_eq!(outcome, stopped(reason), "{error:?}");
            // Nothing more runs. Only a lost watch may have let pacman change something, and then the person is told.
            assert_eq!(fake.ran.len(), 7);
            let said = if matches!(error, RunnerError::Io) {
                vec![Notice::RemovalCheckSkipped]
            } else {
                vec![]
            };
            assert_eq!(notices(&events), said, "{error:?}");
        }
    }

    // ---- golden rule 10: pacman's own questions (WBS 6.20) ---------------------------------------------------

    fn go_install(
        details: Option<Result<RunOutput, RunnerError>>,
        check: Result<RunOutput, RunnerError>,
        prepare: impl FnOnce(&mut Fake),
    ) -> (JobResult, Vec<Event>, Fake) {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut script = clean_install_script(&request);
        script[4] = check;
        if let Some(details) = details {
            script[3] = details;
        }
        let _ = items;
        let mut fake = Fake::new(script);
        prepare(&mut fake);
        let (result, events) = go_full(&request, &mut fake);
        (result, events, fake)
    }

    fn real_run_started(fake: &Fake) -> bool {
        fake.ran.iter().any(|c| {
            matches!(
                c,
                PacmanCommand::RealInstall(_) | PacmanCommand::RealUpdate(_)
            )
        })
    }

    /// The install check has a folder of its own: made, then pacman asked, then its cache looked at. Nothing of the
    /// shared private folder is prepared, held, filled or looked at (WBS 6.22).
    #[test]
    fn the_check_of_an_install_runs_in_a_folder_of_its_own_and_uses_nothing_shared() {
        let (result, _, fake) = go_install(None, passes(INSTALL), |_| {});
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(fake.prepared, 0);
        // Commands before each step: -Qu, dry run, -Q, -Si; the check is the fifth command.
        assert_eq!(fake.cache_made_after, Some(4));
        assert_eq!(fake.cache_judged_after, Some(5));
        // An install moves nothing into the real folder and syncs nothing.
        assert_eq!(fake.moved_after, None);
        assert!(!fake.ran.contains(&PacmanCommand::PrivateSync));
        assert_eq!(result.lists, None);
    }

    /// Review 6.20a R-03 / S-01: what an update or a killed check left in the shared private folder is not an
    /// install's business.
    #[test]
    fn a_private_lock_or_a_stale_list_does_not_stop_an_install() {
        let (result, _, fake) = go_install(None, passes(INSTALL), |fake| {
            fake.private_lock = true;
            fake.prepare_result = Err(ListsError::Busy);
        });
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(fake.prepared, 0);
    }

    #[test]
    fn a_question_from_pacman_refuses_the_install() {
        let (result, events, fake) = go_install(None, checks(CHECK_QUESTION), |_| {});
        assert_eq!(result.outcome, Outcome::Error(ErrorKind::ProviderNotChosen));
        assert!(!real_run_started(&fake), "{:?}", fake.ran);
        assert!(matches!(
            events.as_slice(),
            [
                Event::Progress(p),
                Event::Step(Step::ReadingDetails),
                Event::Step(Step::CheckingChoices)
            ] if p.phase == Phase::Checking
        ));
        assert_eq!(fake.cache_judged_after, Some(5));
    }

    /// Fail closed: anything pacman prints that the helper does not know stops the job, and the line is passed on.
    #[test]
    fn output_the_helper_does_not_know_refuses_the_install() {
        let (stdout, stderr) = CHECK_NONE;
        let new_line = format!("warning: something new\n{stderr}");
        for check in [
            checks((stdout, &new_line)),
            checks(CHECK_REPLACE),
            // The same output with another exit status is not a check that passed.
            out(0, stdout, stderr),
            out(2, stdout, stderr),
            checks(("", "error: target not found: x\n")),
        ] {
            let (result, _, fake) = go_install(None, check.clone(), |_| {});
            assert!(
                matches!(
                    result.outcome,
                    Outcome::Error(ErrorKind::UnrecognisedOutput(_))
                ),
                "{check:?}: {:?}",
                result.outcome
            );
            assert!(!real_run_started(&fake), "{check:?}");
        }
        let (result, _, _) = go_install(None, checks((stdout, &new_line)), |_| {});
        let Outcome::Error(ErrorKind::UnrecognisedOutput(details)) = result.outcome else {
            panic!("{:?}", result.outcome);
        };
        assert!(
            details.as_str().starts_with("warning: something new\n"),
            "{}",
            details.as_str()
        );
    }

    #[test]
    fn a_check_that_could_not_finish_refuses_the_install() {
        let (stdout, stderr) = CHECK_NONE;
        let cut = |exit: Option<i32>, timed_out: bool, truncated: bool| {
            Ok(RunOutput {
                exit,
                stdout: stdout.to_string(),
                stderr: stderr.to_string(),
                timed_out,
                truncated,
            })
        };
        for (check, stop) in [
            (Err(RunnerError::Spawn), Some(StopReason::PacmanNotStarted)),
            // pacman's own last words (the download question) are all there is: they stay pacman's.
            (cut(None, false, false), None),
            (cut(Some(1), false, true), Some(StopReason::OutputTooLong)),
        ] {
            let (result, _, fake) = go_install(None, check.clone(), |_| {});
            match stop {
                None => assert!(
                    matches!(result.outcome, Outcome::Error(ErrorKind::PacmanFailed(_))),
                    "{check:?}: {:?}",
                    result.outcome
                ),
                Some(reason) => assert_eq!(result.outcome, stopped(reason), "{check:?}"),
            }
            assert!(!real_run_started(&fake));
            assert_eq!(fake.cache_judged_after, Some(5), "{check:?}");
        }
    }

    /// "Checked empty after (refuse if not)": output that passed does not help.
    #[test]
    fn a_cache_that_is_not_empty_after_the_check_refuses() {
        let (result, _, fake) = go_install(None, passes(INSTALL), |fake| {
            fake.judge_cache_result = Err(ListsError::CheckCache);
        });
        assert_eq!(result.outcome, stopped(StopReason::CheckFolderUnexpected));
        assert!(!real_run_started(&fake));
    }

    // Review 6.20a S-04: each check gets a new folder, so every cause is gone on the next try; a restart helps only when
    // all the names of this boot are used. The same code for an update's check cache; the app says the words (6.7a).
    #[test]
    fn a_check_folder_that_was_not_as_expected_says_try_again_for_installs_and_updates() {
        assert_eq!(
            lists_failure(ListsError::CheckCache),
            ErrorKind::HelperStopped(StopReason::CheckFolderUnexpected)
        );
        let (request, mut fake) = update_script(passes(UPDATE));
        fake.make_cache_result = Err(ListsError::CheckCache);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::CheckFolderUnexpected));
    }

    /// Review 6.22 R-01 (the human's decision): whatever goes wrong making an install's check folder (mkdir, a link, a
    /// look at it, a folder that is not as required) says the same words as a cache that was not as expected.
    #[test]
    fn a_check_folder_that_cannot_be_made_refuses_before_pacman_is_asked_with_the_folder_words() {
        for (index, error) in [
            ListsError::FolderUnusable,
            ListsError::CheckCache,
            ListsError::Io,
            ListsError::BadFile,
            ListsError::Locked,
            ListsError::Busy,
        ]
        .into_iter()
        .enumerate()
        {
            let (result, _, fake) = go_install(None, passes(INSTALL), |fake| {
                fake.make_cache_result = Err(error)
            });
            assert_eq!(
                result.outcome,
                stopped(StopReason::CheckFolderUnexpected),
                "{index}: {error:?}"
            );
            assert_eq!(fake.ran.len(), 4, "{index}: {:?}", fake.ran);
        }
    }

    /// The same words when the look at the folder after the check says it is not as required.
    #[test]
    fn a_check_folder_that_is_not_as_required_afterwards_says_the_folder_words() {
        for error in [ListsError::FolderUnusable, ListsError::Io] {
            let (result, _, fake) = go_install(None, passes(INSTALL), |fake| {
                fake.judge_cache_result = Err(error)
            });
            assert_eq!(
                result.outcome,
                stopped(StopReason::CheckFolderUnexpected),
                "{error:?}"
            );
            assert!(!real_run_started(&fake));
        }
    }

    /// Kept from the older rule: the package a request names for a dependency must provide it.
    #[test]
    fn an_answer_whose_chosen_package_does_not_provide_the_dependency_is_refused() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let si: String = items.iter().map(|i| record(i, "None", "None")).collect();
        let mut fake = Fake::new(vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            ok("pacman 7.1.0-1\n"),
            ok(&si),
        ]);
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Error(ErrorKind::ProviderNotChosen));
        assert_eq!(fake.ran.len(), 4, "{:?}", fake.ran);
    }

    #[test]
    fn an_answer_naming_a_package_outside_the_list_is_refused() {
        let mut request = request(INSTALL);
        let items = transaction_of(&request);
        if let Action::Install(install) = &mut request.action {
            install.providers[0].chosen = pkg("extra", "somewhere-else");
        }
        let mut fake = Fake::new(vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            ok("pacman 7.1.0-1\n"),
            ok(&si_text(&items)),
        ]);
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Error(ErrorKind::ProviderNotChosen));
    }

    #[test]
    fn details_that_cannot_be_read_or_name_another_version_refuse() {
        let items = transaction_of(&request(INSTALL));
        let si = si_text(&items);
        let newer = si.replacen(&items[0].version, "99-1", 1);
        let (result, _, _) = go_install(Some(ok(&newer)), passes(INSTALL), |_| {});
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged)
        );
        for (details, reason) in [
            (Err(RunnerError::Spawn), StopReason::PacmanNotStarted),
            (ok("garbage\n"), StopReason::DetailsUnreadable),
            (ok(""), StopReason::DetailsUnreadable),
        ] {
            let (result, _, fake) = go_install(Some(details.clone()), passes(INSTALL), |_| {});
            assert_eq!(result.outcome, stopped(reason), "{details:?}");
            assert_eq!(fake.ran.len(), 4);
        }
    }

    // ---- the check's list must be the confirmed list (review R-02) ----------------------------------------------

    /// Lists that are not `items`: one package fewer, one more, another version, another repository.
    fn other_lists(items: &[TransactionItem]) -> Vec<Vec<TransactionItem>> {
        let fewer = items[1..].to_vec();
        let mut more = items.to_vec();
        more.push(TransactionItem {
            repo: "extra".to_string(),
            name: "unasked".to_string(),
            version: "1-1".to_string(),
        });
        let mut version = items.to_vec();
        version[0].version = "99-1".to_string();
        let mut name = items.to_vec();
        name[0].name = "another".to_string();
        vec![fewer, more, version, name]
    }

    /// R-01: a check that looks at another installed set resolves another list, and has no question to ask.
    #[test]
    fn a_check_that_lists_something_else_refuses_the_install() {
        let items = transaction_of(&request(INSTALL));
        let mut repository = items.clone();
        repository[0].repo = "core".to_string();
        let mut outputs: Vec<String> = other_lists(&items)
            .iter()
            .flat_map(|other| [table(other), one_line(other)])
            .collect();
        // Only the table says which repository.
        outputs.push(table(&repository));
        for stdout in outputs {
            let (result, _, fake) = go_install(None, listing(&stdout), |_| {});
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::TransactionChanged),
                "{stdout}"
            );
            assert!(!real_run_started(&fake), "{stdout}");
        }
    }

    /// Either form of the list passes, in any order.
    #[test]
    fn a_check_that_lists_the_confirmed_packages_goes_on() {
        let mut items = transaction_of(&request(INSTALL));
        items.reverse();
        for stdout in [table(&items), one_line(&items)] {
            let (result, _, _) = go_install(None, listing(&stdout), |_| {});
            assert_eq!(result.outcome, Outcome::Ok, "{stdout}");
        }
    }

    #[test]
    fn a_check_that_lists_something_else_refuses_the_update_with_the_lists_untouched() {
        for other in other_lists(&transaction_of(&request(UPDATE))) {
            let (request, mut fake) = update_script(listing(&table(&other)));
            let (result, _) = go_full(&request, &mut fake);
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::TransactionChanged),
                "{other:?}"
            );
            assert_eq!(fake.moved_after, None);
            assert_eq!(result.lists, Some(ListsState::Untouched));
        }
    }

    // ---- pacman's database must be where Tidewise looks (review R-01) ---------------------------------------------

    #[test]
    fn the_database_location_is_asked_before_anything_else() {
        for text in [INSTALL, UPDATE] {
            let request = request(text);
            let mut fake = Fake::new(vec![]);
            let _ = go(&request, &mut fake);
            assert_eq!(fake.location_asked_after, Some(0), "{text}");
        }
        let (result, _, fake) = go_install(None, passes(INSTALL), |f| {
            f.location = ok("/var/lib/pacman\n");
        });
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(fake.location_asked_after, Some(0));
    }

    #[test]
    fn a_moved_database_refuses_every_job_before_anything_runs() {
        for text in [INSTALL, UPDATE] {
            let request = request(text);
            let mut fake = Fake::new(vec![]);
            fake.location = ok("/srv/db\n");
            let (result, _) = go_full(&request, &mut fake);
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::UnsupportedDatabaseLocation(Details::from_raw(
                    "DBPath = /srv/db"
                ))),
                "{text}"
            );
            assert!(fake.ran.is_empty(), "{:?}", fake.ran);
            assert_eq!(fake.prepared, 0);
            assert_eq!(
                result.lists,
                (text == UPDATE).then_some(ListsState::Untouched)
            );
        }
    }

    #[test]
    fn a_database_location_that_cannot_be_read_refuses() {
        for (answer, stop) in [
            (Err(RunnerError::Spawn), Some(StopReason::PacmanNotStarted)),
            (out(1, "", "error: config file could not be read\n"), None),
            (
                out(1, "/var/lib/pacman/\n", ""),
                Some(StopReason::SilentExit(1)),
            ),
        ] {
            let request = request(INSTALL);
            let mut fake = Fake::new(vec![]);
            fake.location = answer.clone();
            let (outcome, _) = go(&request, &mut fake);
            match stop {
                None => assert!(
                    matches!(outcome, Outcome::Error(ErrorKind::PacmanFailed(_))),
                    "{answer:?}: {outcome:?}"
                ),
                Some(reason) => assert_eq!(outcome, stopped(reason), "{answer:?}"),
            }
            assert!(fake.ran.is_empty(), "{:?}", fake.ran);
        }
    }

    // ---- no downgrades (WBS 6.20) ----------------------------------------------------------------------------

    fn compare(installed: &str, new: &str) -> PacmanCommand {
        PacmanCommand::VersionCompare {
            installed: installed.to_string(),
            new: new.to_string(),
        }
    }

    /// An install of `INSTALL` on a system where dbeaver is installed as `have`; `answers` is what vercmp says.
    fn install_over(
        have: &str,
        answers: Vec<Result<RunOutput, RunnerError>>,
    ) -> (Outcome, Fake, String) {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let new = items
            .iter()
            .find(|i| i.name == "dbeaver")
            .map(|i| i.version.clone())
            .unwrap();
        let mut script = clean_install_script(&request);
        script[2] = ok(&format!("pacman 7.1.0-1\ndbeaver {have}\n"));
        script.splice(3..3, answers);
        let mut fake = Fake::new(script);
        let (outcome, _) = go(&request, &mut fake);
        (outcome, fake, new)
    }

    #[test]
    fn a_newer_installed_version_refuses_the_install_and_says_which() {
        let (outcome, fake, new) = install_over("99.0-1", vec![ok("1\n")]);
        assert_eq!(
            outcome,
            Outcome::Error(ErrorKind::DowngradeNotSupported(Downgrade {
                package: Details::from_raw("dbeaver"),
                installed: Details::from_raw("99.0-1"),
                new: Details::from_raw(&new),
            }))
        );
        assert_eq!(fake.ran[3], compare("99.0-1", &new), "{:?}", fake.ran);
        assert_eq!(fake.ran.len(), 4, "{:?}", fake.ran);
        assert_eq!(fake.prepared, 0);
    }

    #[test]
    fn an_older_or_equal_installed_version_goes_on() {
        for answer in ["-1\n", "0\n"] {
            let (outcome, fake, _) = install_over("1.0-1", vec![ok(answer)]);
            assert_eq!(outcome, Outcome::Ok, "{answer:?}: {:?}", fake.ran);
        }
        // The same text is the same version: nothing to ask.
        let new = transaction_of(&request(INSTALL))
            .into_iter()
            .find(|i| i.name == "dbeaver")
            .unwrap()
            .version;
        let (outcome, fake, _) = install_over(&new, vec![]);
        assert_eq!(outcome, Outcome::Ok);
        assert!(
            !fake
                .ran
                .iter()
                .any(|c| matches!(c, PacmanCommand::VersionCompare { .. }))
        );
    }

    #[test]
    fn a_comparison_that_cannot_be_trusted_refuses() {
        for (answer, reason) in [
            (Err(RunnerError::Spawn), StopReason::PacmanNotStarted),
            (ok(""), StopReason::VersionsNotCompared),
            (ok("2\n"), StopReason::VersionsNotCompared),
            (ok("1\n1\n"), StopReason::VersionsNotCompared),
            (out(1, "-1\n", ""), StopReason::VersionsNotCompared),
        ] {
            let (outcome, fake, _) = install_over("1.0-1", vec![answer.clone()]);
            assert_eq!(outcome, stopped(reason), "{answer:?}");
            assert_eq!(fake.ran.len(), 4, "{answer:?}");
        }
        // A version with another character is never handed to vercmp.
        let (outcome, fake, _) = install_over("1.0;x", vec![]);
        assert_eq!(outcome, stopped(StopReason::VersionUnreadable));
        assert_eq!(fake.ran.len(), 3, "{:?}", fake.ran);
    }

    /// An update can force a downgrade: a new version of one package needs an older version of another.
    #[test]
    fn a_downgrade_in_an_update_refuses_with_the_lists_untouched() {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let (name, new) = (items[0].name.clone(), items[0].version.clone());
        let installed =
            installed_text(&items).replace(&format!("{name} {new}\n"), &format!("{name} 999-1\n"));
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed),
            ok(&plain_si(&items)),
            ok("1\n"),
        ]);
        let (result, _) = go_full(&request, &mut fake);
        assert!(
            matches!(
                result.outcome,
                Outcome::Error(ErrorKind::DowngradeNotSupported(_))
            ),
            "{:?}",
            result.outcome
        );
        assert_eq!(fake.ran.last(), Some(&compare("999-1", &new)));
        assert_eq!(fake.moved_after, None);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    // ---- update -------------------------------------------------------------------------------------------

    #[test]
    fn a_system_update_syncs_a_private_copy_compares_moves_it_in_and_compares_again_before_updating()
     {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)), // the list check: -Q, then -Si
            ok(&plain_si(&items)),
            passes(UPDATE),
            ok(&print_text(&items)), // the real lists, after the move
            ok("pacman 7.1.0-1\n"),
            ok(REAL_INSTALL_OUT),
            ok(&installed_text(&items)),
        ]);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            fake.ran,
            vec![
                PacmanCommand::PrivateSync,
                PacmanCommand::PrivateDryRunUpdate(vec![]),
                PacmanCommand::ListInstalled,
                private_details(&request),
                PacmanCommand::CheckUpdate(CACHE),
                PacmanCommand::DryRunUpdate(vec![]),
                PacmanCommand::ListInstalled,
                PacmanCommand::RealUpdate(vec![]),
                PacmanCommand::ListInstalled,
            ]
        );
        // The folder was made and checked once, before the first command; the move happened after the private dry run,
        // the list check and pacman's own check (five commands had run) and before the dry run on the real lists.
        assert_eq!(fake.prepared, 1);
        assert_eq!(fake.moved_after, Some(5));
        assert_eq!(result.lists, Some(ListsState::Moved));
        // One refresh, and it is the private one: no command refreshes the real lists.
        assert_eq!(
            fake.ran
                .iter()
                .filter(|c| **c == PacmanCommand::PrivateSync)
                .count(),
            1
        );
        assert!(fake.ran.iter().all(|c| !refreshes_the_real_lists(c)));
        assert!(!fake.ran.contains(&PacmanCommand::PendingUpdates));
    }

    #[test]
    fn a_locked_database_stops_the_private_sync_and_nothing_else_runs() {
        let request = request(UPDATE);
        let mut fake = Fake::new(vec![out(1, "", LOCK_SYNC_ERR)]);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, Outcome::Error(ErrorKind::DatabaseLocked));
        assert_eq!(fake.ran, vec![PacmanCommand::PrivateSync]);
        assert_eq!(fake.moved_after, None);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn a_private_sync_that_fails_for_another_reason_is_pacman_failed() {
        let request = request(UPDATE);
        let mut fake = Fake::new(vec![out(
            1,
            "",
            "error: failed to synchronize all databases (invalid url)\n",
        )]);
        let (result, _) = go_full(&request, &mut fake);
        assert!(matches!(
            result.outcome,
            Outcome::Error(ErrorKind::PacmanFailed(_))
        ));
        assert_eq!(fake.ran, vec![PacmanCommand::PrivateSync]);
        assert_eq!(fake.moved_after, None);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn an_update_whose_private_dry_run_differs_is_a_changed_transaction_and_moves_nothing() {
        let request = request(UPDATE);
        let mut items = transaction_of(&request);
        items.pop();
        let mut fake = Fake::new(vec![ok(SYNC_OUT), ok(&print_text(&items))]);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged)
        );
        assert_eq!(
            fake.ran,
            vec![
                PacmanCommand::PrivateSync,
                PacmanCommand::PrivateDryRunUpdate(vec![])
            ]
        );
        assert_eq!(fake.moved_after, None, "the lists were moved in anyway");
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn a_dry_run_that_differs_on_the_real_lists_after_the_move_is_reported_as_moved() {
        // Another root process changed the lists between the move and the check (T-09): the helper refuses, and the
        // journal must say the real lists were replaced.
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let mut changed = items.clone();
        changed.pop();
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(&plain_si(&items)),
            passes(UPDATE),
            ok(&print_text(&changed)),
        ]);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged)
        );
        assert_eq!(fake.ran.len(), 6);
        assert_eq!(fake.moved_after, Some(5));
        assert_eq!(result.lists, Some(ListsState::Moved));
    }

    #[test]
    fn a_private_lock_refuses_before_pacman_runs_with_the_restart_text() {
        let request = request(UPDATE);
        let mut fake = Fake::new(vec![]);
        fake.private_lock = true;
        let (result, _) = go_full(&request, &mut fake);
        // Only an update reaches this look now (an install has a folder of its own, WBS 6.22). The words ("an earlier
        // update was interrupted", restart) are the app's (6.7a); a running sync would have been refused as Busy.
        assert_eq!(result.outcome, stopped(StopReason::PrivateLockLeft));
        assert_eq!(fake.ran, vec![]);
        assert_eq!(fake.prepared, 1);
        assert_eq!(fake.moved_after, None);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn a_private_folder_held_by_another_helper_is_database_locked_and_nothing_runs() {
        let request = request(UPDATE);
        let mut fake = Fake::new(vec![]);
        fake.prepare_result = Err(ListsError::Busy);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, Outcome::Error(ErrorKind::DatabaseLocked));
        assert_eq!(fake.ran, vec![]);
        assert_eq!(fake.moved_after, None);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn a_private_folder_that_is_not_as_required_refuses_before_pacman_runs() {
        let request = request(UPDATE);
        let mut fake = Fake::new(vec![]);
        fake.prepare_result = Err(ListsError::FolderUnusable);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::ListsFolderUnusable));
        assert_eq!(fake.ran, vec![]);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn a_refused_move_stops_the_update_with_its_own_text_and_the_lists_untouched() {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        for (error, expected) in [
            (ListsError::Locked, None),
            (
                ListsError::StoppedSigning,
                Some(StopReason::RepositoryStoppedSigning),
            ),
            (ListsError::BadFile, Some(StopReason::ListUntrusted)),
            (ListsError::Io, Some(StopReason::ListsNotCopied)),
        ] {
            let mut fake = Fake::new(vec![
                ok(SYNC_OUT),
                ok(&print_text(&items)),
                ok(&installed_text(&items)),
                ok(&plain_si(&items)),
                passes(UPDATE),
            ]);
            fake.move_result = Err(MoveError { error, renamed: 0 });
            let (result, _) = go_full(&request, &mut fake);
            match expected {
                None => assert_eq!(result.outcome, Outcome::Error(ErrorKind::DatabaseLocked)),
                Some(reason) => assert_eq!(result.outcome, stopped(reason), "{error:?}"),
            }
            assert_eq!(
                fake.ran.len(),
                5,
                "{error:?}: nothing runs after a refused move"
            );
            assert_eq!(result.lists, Some(ListsState::Untouched), "{error:?}");
        }
    }

    #[test]
    fn a_move_that_renamed_nothing_is_not_reported_as_moved() {
        // Review 6.10b R-05: the journal's TIDEWISE_LISTS must tell the truth about the real lists.
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(&plain_si(&items)),
            passes(UPDATE),
            ok(&print_text(&items)), // the real dry run still equals the list
            ok("pacman 7.1.0-1\n"),
            ok(REAL_INSTALL_OUT),
            ok(&installed_text(&items)),
        ]);
        fake.move_result = Ok(0);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(result.lists, Some(ListsState::Untouched));
    }

    #[test]
    fn a_move_that_stopped_after_some_renames_is_reported_as_moved() {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(&plain_si(&items)),
            passes(UPDATE),
        ]);
        fake.move_result = Err(MoveError {
            error: ListsError::Io,
            renamed: 1,
        });
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::ListsNotCopied));
        assert_eq!(fake.ran.len(), 5);
        assert_eq!(result.lists, Some(ListsState::Moved));
    }

    /// The folder the private copy of the package lists lives in (decision 0007).
    const PRIVATE_LISTS: &str = "/run/tidewise-helper-lists/";

    /// True if `command` refreshes package lists (`-y`, in any short option) anywhere but in the private copy.
    fn refreshes_the_real_lists(command: &PacmanCommand) -> bool {
        let args = crate::pacman_args::args(command).unwrap();
        let before_the_names: Vec<&String> = args.iter().take_while(|a| *a != "--").collect();
        let refreshes = before_the_names
            .iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('y'));
        let private = args
            .windows(2)
            .any(|pair| pair[0] == "--dbpath" && pair[1] == PRIVATE_LISTS);
        refreshes && !private
    }

    #[test]
    fn a_refused_update_does_not_leave_the_real_lists_refreshed() {
        // The flow that syncs (review 5.8 R-02, golden rule 4): the dry run differs from the confirmed list, so the
        // helper refuses, and no command it ran may have refreshed the real package lists.
        for text in [UPDATE] {
            let request = request(text);
            let mut items = transaction_of(&request);
            items.pop();
            let mut fake = Fake::new(vec![ok(SYNC_OUT), ok(&print_text(&items))]);
            let (outcome, _) = go(&request, &mut fake);
            assert_eq!(outcome, Outcome::Error(ErrorKind::TransactionChanged));
            assert_eq!(fake.ran.len(), 2, "{:?}", fake.ran);
            assert_eq!(fake.moved_after, None, "the lists were moved in anyway");
            for command in &fake.ran {
                assert!(
                    !refreshes_the_real_lists(command),
                    "a refused update refreshed the real package lists: {command:?}"
                );
            }
        }
    }

    #[test]
    fn a_declined_replacement_in_an_update_is_a_notice_not_an_error() {
        // The dry run lists new-pkg (it always does); --ask 66 declined the replacement, so it is not installed.
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let partial = items
            .iter()
            .skip(1)
            .map(|i| format!("{} {}\n", i.name, i.version))
            .collect::<String>();
        let partial = format!("pacman 7.1.0-1\n{partial}");
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(&plain_si(&items)),
            passes(UPDATE),
            ok(&print_text(&items)),
            ok("pacman 7.1.0-1\n"),
            ok(REAL_INSTALL_OUT),
            ok(&partial),
        ]);
        let (outcome, events) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Ok);
        assert_eq!(notices(&events), vec![Notice::PackagesNotInstalled(1)]);
    }

    // ---- live progress (WBS 6.17) --------------------------------------------------------------------------

    fn steps(events: &[Event]) -> Vec<Step> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Step(step) => Some(*step),
                _ => None,
            })
            .collect()
    }

    fn output_lines(events: &[Event]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Output(line) => Some(line.as_str()),
                _ => None,
            })
            .collect()
    }

    fn clean_install() -> (Request, Fake) {
        let request = request(INSTALL);
        let fake = Fake::new(clean_install_script(&request));
        (request, fake)
    }

    #[test]
    fn an_install_says_its_steps_in_order() {
        let (request, mut fake) = clean_install();
        let (_, events) = go(&request, &mut fake);
        assert_eq!(
            steps(&events),
            vec![
                Step::ReadingDetails,
                Step::CheckingChoices,
                Step::VerifyingDownloads
            ]
        );
    }

    #[test]
    fn an_update_says_its_steps_in_order() {
        let (request, mut fake) = update_script(passes(UPDATE));
        let (outcome, events) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Ok);
        assert_eq!(
            steps(&events),
            vec![
                Step::GettingLists,
                Step::ReadingDetails,
                Step::CheckingChoices,
                Step::CheckingAgain,
                Step::VerifyingDownloads
            ]
        );
    }

    #[test]
    fn only_the_sync_and_the_runs_that_change_something_are_watched_and_shown() {
        let (request, mut fake) = clean_install();
        let (_, events) = go(&request, &mut fake);
        assert_eq!(
            fake.watched_runs,
            vec![
                PacmanCommand::RealInstall(names_of(&the_install(&request))),
                PacmanCommand::MarkAsDeps(vec![pkg("extra", "jre-openjdk")]),
            ]
        );
        let shown = output_lines(&events);
        assert!(shown.contains(&"installing prov-b..."), "{shown:?}");
        // Nothing of a dry run or a check.
        assert!(
            !shown.iter().any(|line| line.starts_with("extra/")),
            "{shown:?}"
        );

        let (request, mut fake) = update_script(passes(UPDATE));
        go(&request, &mut fake);
        assert_eq!(
            fake.watched_runs,
            vec![
                PacmanCommand::PrivateSync,
                PacmanCommand::RealUpdate(Vec::new())
            ]
        );
    }

    #[test]
    fn the_cache_folders_are_asked_before_the_list_of_installed_packages_is_taken() {
        let (request, mut fake) = clean_install();
        go(&request, &mut fake);
        let real = fake
            .ran
            .iter()
            .position(|c| matches!(c, PacmanCommand::RealInstall(_)))
            .unwrap();
        // Review R-05: nothing new runs between the installed list (the removal check's baseline) and the real run.
        let baseline = real - 1;
        assert_eq!(fake.ran[baseline], PacmanCommand::ListInstalled);
        assert_eq!(fake.cache_folders_asked_after, Some(baseline));
        assert_eq!(
            fake.watched,
            // The five lines of the dry run said 1024 bytes each (`print_text`).
            vec![(
                "packages /var/cache/pacman/pkg/ 5 5120".to_string(),
                baseline
            )]
        );
    }

    #[test]
    fn an_update_watches_the_lists_before_the_sync_and_the_packages_before_the_real_run() {
        let (request, mut fake) = update_script(passes(UPDATE));
        go(&request, &mut fake);
        assert_eq!(fake.watched.first(), Some(&("lists".to_string(), 0)));
        let real = fake
            .ran
            .iter()
            .position(|c| matches!(c, PacmanCommand::RealUpdate(_)))
            .unwrap();
        assert_eq!(fake.watched.last().map(|(_, at)| *at), Some(real - 1));
        assert_eq!(fake.watched.len(), 2);
    }

    /// Decision 0019: the watch gets the total of the dry run that was checked right before the real run. An update
    /// has two (a private copy, then the real lists): only the last one counts, as the real run follows it.
    #[test]
    fn the_watch_gets_the_total_of_the_last_dry_run_before_the_real_run() {
        let (update, mut fake) = update_script(passes(UPDATE));
        let items = transaction_of(&update);
        fake.script[1] = ok(&print_text_sized(&items, 1));
        fake.script[5] = ok(&print_text_sized(&items, 7));
        go(&update, &mut fake);
        let n = items.len();
        assert_eq!(
            fake.watched.last().map(|(what, _)| what.clone()),
            Some(format!("packages /var/cache/pacman/pkg/ {n} {}", 7 * n))
        );

        let install = request(INSTALL);
        let items = transaction_of(&install);
        let mut script = clean_install_script(&install);
        script[1] = ok(&print_text_sized(&items, 300));
        let mut fake = Fake::new(script);
        go(&install, &mut fake);
        let n = items.len();
        assert_eq!(
            fake.watched.last().map(|(what, _)| what.clone()),
            Some(format!("packages /var/cache/pacman/pkg/ {n} {}", 300 * n))
        );
    }

    #[test]
    fn what_the_downloads_show_is_passed_on() {
        let (request, mut fake) = clean_install();
        fake.activity = Some(Activity::Unknown);
        let (_, events) = go(&request, &mut fake);
        assert!(events.contains(&Event::Activity(Activity::Unknown)));
    }

    #[test]
    fn cache_folders_that_cannot_be_read_mean_no_figures_and_the_job_goes_on() {
        for answer in [
            out(1, "", "error: x"),
            ok("relative/path\n"),
            Err(RunnerError::Spawn),
        ] {
            let (request, mut fake) = clean_install();
            fake.cache_folders = answer;
            fake.activity = Some(Activity::Unknown);
            let (outcome, events) = go(&request, &mut fake);
            assert_eq!(outcome, Outcome::Ok);
            assert_eq!(fake.watched, vec![]);
            assert!(!events.iter().any(|e| matches!(e, Event::Activity(_))));
        }
    }

    #[test]
    fn a_job_that_is_refused_never_asks_for_the_cache_folders() {
        let (request, mut fake) = clean_install();
        fake.script[1] = ok("extra/other 1-1\n");
        go(&request, &mut fake);
        assert_eq!(fake.cache_folders_asked_after, None);
        assert_eq!(fake.watched, vec![]);
    }

    /// pacman prints an `error:` line when one mirror is too slow and the next one works (measured). The result is
    /// the exit status, never the words.
    #[test]
    fn a_mirror_error_line_in_a_run_that_works_is_shown_and_changes_nothing() {
        const SLOW: &str = "error: failed retrieving file 'go-1-1-x86_64.pkg.tar.zst' from mirror.example : \
                            Operation too slow. Less than 1 bytes/sec transferred the last 10 seconds";
        let request = request(INSTALL);
        let mut script = clean_install_script(&request);
        script[6] = out(0, REAL_INSTALL_OUT, &format!("{SLOW}\n"));
        let mut fake = Fake::new(script);
        let (outcome, events) = go(&request, &mut fake);
        assert_eq!(outcome, Outcome::Ok);
        assert_eq!(notices(&events), vec![]);
        assert!(output_lines(&events).contains(&SLOW));
    }

    /// 150 lines at once: the limit lets 100 through.
    fn noise() -> String {
        "noise\n".repeat(150)
    }

    fn summaries(events: &[Event]) -> usize {
        output_lines(events)
            .iter()
            .filter(|line| **line == "(50 lines not shown)")
            .count()
    }

    #[test]
    fn a_noisy_run_says_what_was_left_out_and_the_result_counts_it() {
        for real in [ok(&noise()), out(1, &noise(), "error: x")] {
            let request = request(INSTALL);
            let mut script = clean_install_script(&request);
            script[6] = real;
            let mut fake = Fake::new(script);
            let (result, events) = go_full(&request, &mut fake);
            assert_eq!(summaries(&events), 1);
            assert_eq!(result.lines_not_shown, 50);
        }
    }

    #[test]
    fn a_noisy_sync_says_it_too() {
        let (request, mut fake) = update_script(passes(UPDATE));
        fake.script[0] = ok(&noise());
        let (result, events) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(summaries(&events), 1);
        assert_eq!(result.lines_not_shown, 50);
    }

    // ---- update: no provider pick (golden rule 10, threat model 41) -----------------------------------------

    /// `-Si` of the confirmed list with nothing to provide, need or replace.
    fn plain_si(items: &[TransactionItem]) -> String {
        items.iter().map(|i| record(i, "None", "None")).collect()
    }

    fn private_details(request: &Request) -> PacmanCommand {
        PacmanCommand::PrivatePackageDetails(
            transaction_of(request)
                .iter()
                .map(|item| pkg(&item.repo, &item.name))
                .collect(),
        )
    }

    /// The script of an update up to pacman's check, and what follows a check that passed.
    fn update_script(check: Result<RunOutput, RunnerError>) -> (Request, Fake) {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(&plain_si(&items)),
            check,
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(REAL_INSTALL_OUT),
            ok(&installed_text(&items)),
        ]);
        (request, fake)
    }

    /// Question 20: the update job says it too. The seventh answer is the list before the real run, the ninth after.
    #[test]
    fn an_update_whose_lists_cannot_be_read_says_the_check_was_skipped() {
        for at in [6, 8] {
            let (request, mut fake) = update_script(passes(UPDATE));
            fake.script[at] = out(1, "", "error: cannot\n");
            let (result, events) = go_full(&request, &mut fake);
            assert_eq!(result.outcome, Outcome::Ok, "{at}");
            assert_eq!(result.removal_check, RemovalCheck::Skipped, "{at}");
            assert_eq!(notices(&events), vec![Notice::RemovalCheckSkipped], "{at}");
        }
    }

    #[test]
    fn an_update_asks_pacman_on_the_private_copy_before_anything_moves() {
        let (request, mut fake) = update_script(passes(UPDATE));
        assert_eq!(go(&request, &mut fake).0, Outcome::Ok);
        assert_eq!(
            fake.ran[2..5],
            [
                PacmanCommand::ListInstalled,
                private_details(&request),
                PacmanCommand::CheckUpdate(CACHE)
            ]
        );
        assert_eq!(fake.cache_made_after, Some(4));
        assert_eq!(fake.cache_judged_after, Some(5));
        assert_eq!(fake.moved_after, Some(5));
    }

    #[test]
    fn a_question_or_unknown_output_refuses_the_update_with_the_lists_untouched() {
        for (check, question) in [
            (checks(CHECK_QUESTION), true),
            (checks(CHECK_REPLACE), false),
        ] {
            let (request, mut fake) = update_script(check);
            let (result, _) = go_full(&request, &mut fake);
            match &result.outcome {
                Outcome::Error(ErrorKind::ProviderNotChosen) => assert!(question),
                Outcome::Error(ErrorKind::UnrecognisedOutput(_)) => assert!(!question),
                other => panic!("{other:?}"),
            }
            assert_eq!(fake.moved_after, None, "the lists were moved in anyway");
            assert_eq!(result.lists, Some(ListsState::Untouched));
            assert!(!real_run_started(&fake));
        }
        let (request, mut fake) = update_script(passes(UPDATE));
        fake.judge_cache_result = Err(ListsError::CheckCache);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::CheckFolderUnexpected));
        assert_eq!(fake.moved_after, None);
    }

    #[test]
    fn a_read_that_fails_before_the_check_refuses_the_update_with_the_lists_untouched() {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        for (answers, stop) in [
            (
                vec![out(1, "", "error: cannot list\n")],
                Some(StopReason::InstalledListUnreadable),
            ),
            (
                vec![ok(&installed_text(&items)), ok("not pacman\n")],
                Some(StopReason::DetailsUnreadable),
            ),
            // pacman's own words stay pacman's own words.
            (
                vec![ok(&installed_text(&items)), out(1, "", "error: boom\n")],
                None,
            ),
        ] {
            let mut script = vec![ok(SYNC_OUT), ok(&print_text(&items))];
            script.extend(answers);
            let mut fake = Fake::new(script);
            let (result, _) = go_full(&request, &mut fake);
            match stop {
                None => assert!(
                    matches!(result.outcome, Outcome::Error(ErrorKind::PacmanFailed(_))),
                    "{:?}",
                    result.outcome
                ),
                Some(reason) => assert_eq!(result.outcome, stopped(reason)),
            }
            assert_eq!(fake.moved_after, None);
            assert_eq!(result.lists, Some(ListsState::Untouched));
        }
    }

    #[test]
    fn details_at_another_version_are_a_changed_transaction() {
        let request = request(UPDATE);
        let items = transaction_of(&request);
        let mut newer = items.clone();
        newer[0].version = "9.9-1".to_string();
        let si: String = newer.iter().map(|i| record(i, "None", "None")).collect();
        let mut fake = Fake::new(vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(&si),
        ]);
        let (result, _) = go_full(&request, &mut fake);
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged)
        );
        assert_eq!(fake.moved_after, None);
    }

    #[test]
    fn the_job_says_it_is_checking_before_the_provider_reads() {
        for text in [INSTALL, UPDATE] {
            let request = request(text);
            // Only the lock look has happened when the first event arrives.
            let mut fake = Fake::new(vec![]);
            let (_, events) = go(&request, &mut fake);
            assert!(
                matches!(
                    events.first(),
                    Some(Event::Progress(p)) if p.phase == Phase::Checking && p.current == 0
                ),
                "{text}: {events:?}"
            );
        }
    }

    // ---- update: no replacement (decision of 27 Nov, review 6.5 R-01) ----------------------------------------

    /// An update where `vim` of the list replaces `replaces`; `installed` are further installed packages, `more` what
    /// is answered after the list's `-Si`.
    fn update_replacing(
        text: &str,
        replaces: &str,
        installed: &str,
        more: Vec<Result<RunOutput, RunnerError>>,
    ) -> (JobResult, Fake) {
        let request = request(text);
        let items = transaction_of(&request);
        let si: String = items
            .iter()
            .map(|item| {
                let record = record(item, "None", "None");
                if item.name == items[items.len() - 1].name {
                    record.replace(
                        "Replaces        : None",
                        &format!("Replaces        : {replaces}"),
                    )
                } else {
                    record
                }
            })
            .collect();
        let mut script = vec![
            ok(SYNC_OUT),
            ok(&print_text(&items)),
            ok(&format!("{}{installed}", installed_text(&items))),
            ok(&si),
        ];
        script.extend(more);
        script.extend([
            passes(UPDATE),
            ok(&print_text(&items)),
            ok(&installed_text(&items)),
            ok(REAL_INSTALL_OUT),
            ok(""),
            ok(&installed_text(&items)),
        ]);
        let mut fake = Fake::new(script);
        let (result, _) = go_full(&request, &mut fake);
        (result, fake)
    }

    fn assert_refused_as_replacement(result: &JobResult, fake: &Fake) {
        assert_eq!(
            result.outcome,
            Outcome::Error(ErrorKind::TransactionChanged),
            "{:?}",
            fake.ran
        );
        assert_eq!(fake.moved_after, None, "the lists were moved in anyway");
        assert_eq!(result.lists, Some(ListsState::Untouched));
        assert!(
            !fake
                .ran
                .iter()
                .any(|c| matches!(c, PacmanCommand::RealUpdate(_)))
        );
    }

    #[test]
    fn a_listed_package_that_replaces_an_installed_one_refuses_the_update() {
        // A replacer that is itself installed already (every package of the list is).
        let (result, fake) = update_replacing(UPDATE, "old-pkg", "old-pkg 1-1\n", vec![]);
        assert_refused_as_replacement(&result, &fake);
    }

    /// Review T-01. The last package of the fixture (vim) is installed and names itself.
    #[test]
    fn a_listed_package_that_replaces_its_own_name_refuses_the_update() {
        let items = transaction_of(&request(UPDATE));
        let own = items[items.len() - 1].name.clone();
        let (result, fake) = update_replacing(UPDATE, &own, "", vec![]);
        assert_refused_as_replacement(&result, &fake);
    }

    #[test]
    fn replacing_something_that_is_not_installed_is_no_replacement() {
        let (result, _) = update_replacing(UPDATE, "old-pkg", "", vec![]);
        assert_eq!(result.outcome, Outcome::Ok);
    }

    #[test]
    fn a_versioned_replaces_is_asked_with_pacman_t() {
        let (result, fake) = update_replacing(
            UPDATE,
            "old-pkg<2",
            "old-pkg 3-1\n",
            vec![out(127, "old-pkg<2\n", "")],
        );
        assert_eq!(result.outcome, Outcome::Ok, "{:?}", fake.ran);
        assert_eq!(
            fake.ran[4],
            PacmanCommand::DepTest(tidewise_pacman::Dependency {
                name: "old-pkg".to_string(),
                rule: Some(tidewise_pacman::VersionRule {
                    comparison: tidewise_pacman::Comparison::Less,
                    version: "2".to_string(),
                }),
            })
        );
        let (result, fake) = update_replacing(UPDATE, "old-pkg<2", "old-pkg 1-1\n", vec![ok("")]);
        assert_refused_as_replacement(&result, &fake);
        // An answer that cannot be had refuses too.
        let (result, fake) = update_replacing(
            UPDATE,
            "old-pkg<2",
            "old-pkg 1-1\n",
            vec![out(1, "", "error: boom\n")],
        );
        assert!(matches!(
            result.outcome,
            Outcome::Error(ErrorKind::PacmanFailed(_))
        ));
        assert_eq!(fake.moved_after, None);
    }

    // ---- the words of a failed run are pacman's, everything else is a code (WBS 6.7a) ---------------------

    fn run_output(exit: Option<i32>, stderr: &str, timed_out: bool) -> RunOutput {
        RunOutput {
            exit,
            stdout: String::new(),
            stderr: stderr.to_string(),
            timed_out,
            truncated: false,
        }
    }

    #[test]
    fn a_failed_run_with_words_carries_exactly_those_words_and_without_words_a_code() {
        let words = "error: failed to commit transaction (conflicting files)\n";
        assert_eq!(
            failure_of(&run_output(Some(1), words, false)),
            ErrorKind::PacmanFailed(Details::from_raw(words))
        );
        for (output, reason) in [
            (run_output(None, "", true), StopReason::TimedOut),
            (run_output(None, "error: x\n", true), StopReason::TimedOut),
            (run_output(Some(3), "", false), StopReason::SilentExit(3)),
            (run_output(Some(1), " \n", false), StopReason::SilentExit(1)),
            (
                run_output(Some(300), "", false),
                StopReason::SilentExit(255),
            ),
            (run_output(None, "", false), StopReason::KilledBySignal),
        ] {
            assert_eq!(
                failure_of(&output),
                ErrorKind::HelperStopped(reason),
                "{output:?}"
            );
        }
        // A held lock keeps its own answer.
        assert_eq!(
            failure_of(&run_output(
                Some(1),
                "error: failed to init transaction (unable to lock database)\n",
                false
            )),
            ErrorKind::DatabaseLocked
        );
    }

    #[test]
    fn every_way_the_runner_can_fail_has_its_own_code() {
        for (error, reason) in [
            (RunnerError::Spawn, StopReason::PacmanNotStarted),
            (RunnerError::Io, StopReason::OutputNotRead),
            (
                RunnerError::WorkDir(WorkDirError::WrongMode),
                StopReason::WorkFolderUnusable,
            ),
        ] {
            assert_eq!(
                runner_failure(error),
                ErrorKind::HelperStopped(reason),
                "{error:?}"
            );
        }
        assert_eq!(
            job_folder_unusable(),
            ErrorKind::HelperStopped(StopReason::JobFolderUnusable)
        );
    }

    #[test]
    fn every_private_lists_error_has_its_own_code_and_a_held_lock_stays_a_held_lock() {
        for (error, kind) in [
            (ListsError::Locked, ErrorKind::DatabaseLocked),
            (ListsError::Busy, ErrorKind::DatabaseLocked),
            (
                ListsError::FolderUnusable,
                ErrorKind::HelperStopped(StopReason::ListsFolderUnusable),
            ),
            (
                ListsError::StoppedSigning,
                ErrorKind::HelperStopped(StopReason::RepositoryStoppedSigning),
            ),
            (
                ListsError::BadFile,
                ErrorKind::HelperStopped(StopReason::ListUntrusted),
            ),
            (
                ListsError::Io,
                ErrorKind::HelperStopped(StopReason::ListsNotCopied),
            ),
            (
                ListsError::CheckCache,
                ErrorKind::HelperStopped(StopReason::CheckFolderUnexpected),
            ),
        ] {
            assert_eq!(lists_failure(error), kind, "{error:?}");
        }
        assert_eq!(
            private_lock_left(),
            ErrorKind::HelperStopped(StopReason::PrivateLockLeft)
        );
    }

    #[test]
    fn a_read_that_printed_too_much_or_an_installed_list_that_cannot_be_read_is_a_code() {
        let request = request(INSTALL);
        // `pacman -Q` fails: the list of installed packages is unreadable.
        let items = transaction_of(&request);
        let mut fake = Fake::new(vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            out(1, "", "error: could not open database\n"),
        ]);
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, stopped(StopReason::InstalledListUnreadable));
        // A dry run that is cut off.
        let cut = Ok(RunOutput {
            exit: Some(0),
            stdout: print_text(&items),
            stderr: String::new(),
            timed_out: false,
            truncated: true,
        });
        let mut fake = Fake::new(vec![out(1, "", ""), cut]);
        let (outcome, _) = go(&request, &mut fake);
        assert_eq!(outcome, stopped(StopReason::OutputTooLong));
    }

    // ---- shape --------------------------------------------------------------------------------------------

    #[test]
    fn failure_texts_are_ours_or_pacmans_stderr_never_the_requests() {
        let request = request(INSTALL);
        let items = transaction_of(&request);
        let mut fake = with_check(
            &request,
            vec![
                out(1, "", ""),
                ok(&print_text(&items)),
                ok(""),
                Err(RunnerError::Spawn),
            ],
        );
        let (outcome, _) = go(&request, &mut fake);
        // A fixed sentence of ours is a code now, never pacman's text; the request is nowhere in it.
        assert_eq!(outcome, stopped(StopReason::PacmanNotStarted));
    }

    #[test]
    fn an_unusable_work_folder_has_one_fixed_text_everywhere() {
        let expected = ErrorKind::HelperStopped(StopReason::WorkFolderUnusable);
        assert_eq!(work_folder_unusable(), expected);
        assert_eq!(
            runner_failure(RunnerError::WorkDir(WorkDirError::WrongMode)),
            expected
        );
    }

    #[test]
    fn a_plain_install_never_syncs_and_never_uses_the_update_commands() {
        let request = request(INSTALL);
        let mut fake = Fake::new(clean_install_script(&request));
        let (result, _) = go_full(&request, &mut fake);
        // The shared private folder is not used at all (the check has a folder of its own, WBS 6.22): nothing is
        // prepared, synced there or moved out, and the job says nothing about the lists.
        assert_eq!((fake.prepared, fake.moved_after), (0, None));
        assert_eq!(result.lists, None);
        for command in &fake.ran {
            assert!(
                !matches!(
                    command,
                    PacmanCommand::PrivateSync
                        | PacmanCommand::CheckUpdate(_)
                        | PacmanCommand::PrivateDryRunUpdate(_)
                        | PacmanCommand::DryRunUpdate(_)
                        | PacmanCommand::RealUpdate(_)
                ),
                "{command:?}"
            );
        }
    }
}
