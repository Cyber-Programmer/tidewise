//! The removal job (decision 0021, golden rules 5, 8 and 10; threat T-29). Not `removal.rs`, which is the helper's one
//! way to delete a work file of its own.
//!
//! In order: lock look -> `pacman-conf DBPath` -> the check the app's review ran, again, as root, with facts the helper
//! reads itself (`removal_list_with`: targets installed -> protected targets -> `-Rs --print` -> protected full list)
//! -> that list must equal the confirmed one, names and versions -> `-Q`, which must be readable and hold every
//! confirmed package -> `-Rs --noconfirm` -> `-Q` -> exactly the confirmed packages must be gone. Nothing is taken from the request but the target names and the list to compare
//! with: no option, no path, and no word about what is protected.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Output};

use tidewise_helper_protocol::{
    Details, ErrorKind, Event, InstalledItem, Notice, ProtectedKind, ProtectedPackage,
    RemovalRefusal, Remove, Step as Starting, StopReason,
};
use tidewise_names::{Protected, ProtectedFamily};
use tidewise_pacman::{
    PacmanError, Refusal, RemovalCheck as ListCheck, RemovalError, RemovalLine,
    parse_removal_refusal, removal_list_with,
};

use crate::flows::{
    Counts, RemovalCheck, Step, check_database_location, check_lock, checking, failure_of,
    read_installed_list, runner_failure, starting, stop, total_of,
};
use crate::output::installed_versions;
use crate::pacman_args::{PacmanCommand, args, program};
use crate::progress::ProgressTracker;
use crate::relay::Relay;
use crate::runner::{RunOutput, Runner, RunnerError};

pub(crate) fn remove_job(
    remove: &Remove,
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
    not_shown: &mut u32,
) -> (Step, Counts) {
    let total = total_of(remove.transaction.len());
    let before_the_real_run = (|| -> Result<String, ErrorKind> {
        check_lock(runner)?;
        checking(on_event, total);
        starting(on_event, Starting::ReadingDetails);
        check_database_location(runner)?;
        let listed = listed_now(runner, &remove.targets)?;
        if !same_list(&remove.transaction, &listed) {
            return Err(ErrorKind::TransactionChanged);
        }
        baseline(runner, &remove.transaction)
    })();
    let before = match before_the_real_run {
        Ok(before) => before,
        Err(kind) => return (Err(kind), Counts::default()),
    };
    real_removal(
        remove,
        &before,
        runner,
        on_event,
        &mut ProgressTracker::new(total),
        not_shown,
    )
}

/// What removing `targets` would take now, by the same code as the app's review, or why it is refused.
fn listed_now(runner: &mut dyn Runner, targets: &[String]) -> Result<Vec<RemovalLine>, ErrorKind> {
    let paths = runner.machine_paths();
    let reads = Reads::new(runner);
    let checked = removal_list_with(
        &paths,
        &|program, arguments| reads.run(program, arguments),
        targets,
    );
    // A run that was cut, or could not be made, says more than what the check made of it.
    if let Some(kind) = reads.failed.take() {
        return Err(kind);
    }
    let refused = |refusal| Err(ErrorKind::RemovalRefused(refusal));
    match checked {
        Ok(ListCheck::Listed(lines)) => Ok(lines),
        Ok(ListCheck::NotInstalled(_)) => refused(RemovalRefusal::NotInstalled),
        Ok(ListCheck::GroupName(_)) => refused(RemovalRefusal::GroupName),
        Ok(ListCheck::Needed(_)) => refused(RemovalRefusal::Needed),
        Ok(ListCheck::Held) => refused(RemovalRefusal::Held),
        Ok(ListCheck::Protected(found)) => match found.first() {
            Some(first) => refused(RemovalRefusal::Protected(on_the_wire(first))),
            None => Err(stop(StopReason::ProtectedSetUnreadable)),
        },
        Err(error) => Err(check_failure(error, reads.last.take())),
    }
}

/// Why the check could not be made. `last` is the read it was at.
fn check_failure(error: RemovalError, last: Option<PacmanCommand>) -> ErrorKind {
    // Whatever goes wrong with a fact of the protected set, the answer is the same: nothing is removed on a guess.
    let a_fact = matches!(
        last,
        Some(PacmanCommand::HoldPkg | PacmanCommand::OwnerOf(_))
    );
    match error {
        RemovalError::Pacman(PacmanError::Failed { code, stderr }) if !a_fact => {
            failure_of(&RunOutput {
                exit: code,
                stdout: String::new(),
                stderr,
                timed_out: false,
                truncated: false,
            })
        }
        RemovalError::Pacman(PacmanError::Parse(_) | PacmanError::Inconsistent { .. })
            if !a_fact =>
        {
            match last {
                Some(PacmanCommand::DryRunRemove(_)) => stop(StopReason::DryRunUnreadable),
                _ => stop(StopReason::InstalledListUnreadable),
            }
        }
        RemovalError::Pacman(PacmanError::BadPackageRef { .. }) => {
            stop(StopReason::CommandNotBuilt)
        }
        RemovalError::Pacman(_)
        | RemovalError::Unreadable { .. }
        | RemovalError::UnknownOwner { .. } => stop(StopReason::ProtectedSetUnreadable),
    }
}

/// The reads of the shared check, run by the helper's runner: a cleared environment, time and size caps.
struct Reads<'a> {
    runner: RefCell<&'a mut dyn Runner>,
    /// Why a read could not be made or was cut.
    failed: Cell<Option<ErrorKind>>,
    last: Cell<Option<PacmanCommand>>,
}

impl<'a> Reads<'a> {
    fn new(runner: &'a mut dyn Runner) -> Self {
        Reads {
            runner: RefCell::new(runner),
            failed: Cell::new(None),
            last: Cell::new(None),
        }
    }

    fn run(&self, program: &Path, arguments: &[&str]) -> Result<Output, PacmanError> {
        let stopped = |kind| {
            self.failed.set(Some(kind));
            Err(PacmanError::Check {
                reason: "the helper stopped this read",
            })
        };
        let Some(command) = command_of(program, arguments) else {
            return stopped(stop(StopReason::CommandNotBuilt));
        };
        self.last.set(Some(command.clone()));
        let ran = self.runner.borrow_mut().run(&command, &mut |_| {});
        let output = match ran {
            Ok(output) => output,
            Err(error) => return stopped(runner_failure(error)),
        };
        if output.timed_out {
            return stopped(stop(StopReason::TimedOut));
        }
        if output.truncated {
            return stopped(stop(StopReason::OutputTooLong));
        }
        Ok(Output {
            // `ExitStatus` wants the raw wait status: the code in the second byte, or the signal (9) alone.
            status: ExitStatus::from_raw(match output.exit {
                Some(code) => (code & 0xff) << 8,
                None => 9,
            }),
            stdout: output.stdout.into_bytes(),
            stderr: output.stderr.into_bytes(),
        })
    }
}

/// The read the shared list check asks for, as one of the helper's own commands: only if the program and every argument
/// are exactly what the helper itself would build. Anything else starts nothing.
fn command_of(path: &Path, arguments: &[&str]) -> Option<PacmanCommand> {
    let command = match arguments {
        ["-Qq"] => PacmanCommand::InstalledNames,
        ["-Qg"] => PacmanCommand::InstalledGroups,
        ["HoldPkg"] => PacmanCommand::HoldPkg,
        ["-Qoq", "--", file] => PacmanCommand::OwnerOf(file.to_string()),
        [
            "-Rs",
            "--print",
            "--print-format",
            "%n %v",
            "--",
            names @ ..,
        ] => PacmanCommand::DryRunRemove(names.iter().map(|name| name.to_string()).collect()),
        _ => return None,
    };
    let built = args(&command).ok()?;
    let same = Path::new(program(&command)) == path
        && built
            .iter()
            .map(String::as_str)
            .eq(arguments.iter().copied());
    same.then_some(command)
}

/// The dry run must give exactly the list the person confirmed: the same names at the same versions (T-09).
fn same_list(confirmed: &[InstalledItem], listed: &[RemovalLine]) -> bool {
    let mut confirmed: Vec<(&str, &str)> = confirmed
        .iter()
        .map(|line| (line.name.as_str(), line.version.as_str()))
        .collect();
    let mut listed: Vec<(&str, &str)> = listed
        .iter()
        .map(|line| (line.name.as_str(), line.version.as_str()))
        .collect();
    confirmed.sort_unstable();
    listed.sort_unstable();
    confirmed == listed
}

fn on_the_wire(found: &Protected) -> ProtectedPackage {
    ProtectedPackage {
        package: Details::from_raw(&found.name),
        family: match found.family {
            ProtectedFamily::Core => ProtectedKind::Core,
            ProtectedFamily::Kernel => ProtectedKind::Kernel,
            ProtectedFamily::Bootloader => ProtectedKind::Bootloader,
            ProtectedFamily::Desktop => ProtectedKind::Desktop,
            ProtectedFamily::Audio => ProtectedKind::Audio,
            ProtectedFamily::Network => ProtectedKind::Network,
            ProtectedFamily::Held => ProtectedKind::Held,
        },
    }
}

/// `pacman -Q` right before the real run, which the after-check compares with. As for an install, nothing changes when
/// it cannot be read; and every confirmed package must be in it at its version, so that what `-Rs` is given is still
/// what was confirmed.
fn baseline(runner: &mut dyn Runner, confirmed: &[InstalledItem]) -> Result<String, ErrorKind> {
    let Some(list) = read_installed_list(runner) else {
        return Err(stop(StopReason::InstalledListUnreadable));
    };
    let installed = installed_versions(&list);
    let all_there = confirmed
        .iter()
        .all(|line| installed.get(line.name.as_str()) == Some(&line.version.as_str()));
    if all_there {
        Ok(list)
    } else {
        Err(ErrorKind::TransactionChanged)
    }
}

/// The real removal, and `pacman -Q` again after it.
fn real_removal(
    remove: &Remove,
    before: &str,
    runner: &mut dyn Runner,
    on_event: &mut dyn FnMut(Event),
    tracker: &mut ProgressTracker,
    not_shown: &mut u32,
) -> (Step, Counts) {
    let mut relay = Relay::new(tracker, None, not_shown);
    let command = PacmanCommand::RealRemove(remove.targets.clone());
    let ran = runner.run_watched(&command, &mut |seen| relay.seen(seen, on_event));
    relay.finish(on_event);
    let output = match ran {
        Ok(output) => output,
        // As for an install (R-04): if pacman could not be watched it may have run.
        Err(error) => {
            let mut counts = Counts::default();
            if matches!(error, RunnerError::Io) {
                skipped(on_event, &mut counts);
            }
            return (Err(runner_failure(error)), counts);
        }
    };
    let step = if output.exit == Some(0) && !output.timed_out {
        Ok(())
    } else if stopped_at_holdpkg(&output) {
        Err(ErrorKind::RemovalRefused(RemovalRefusal::Held))
    } else {
        Err(failure_of(&output))
    };
    let after = read_installed_list(runner);
    let counts = compare(on_event, &remove.transaction, before, after.as_deref());
    (step, counts)
}

/// Whether the real run ended at pacman's `HoldPkg` question, which `--noconfirm` answers "no". The same words as the
/// dry run's, after the one heading a real run prints first.
fn stopped_at_holdpkg(output: &RunOutput) -> bool {
    let asked: Vec<&str> = output
        .stdout
        .lines()
        .filter(|line| *line != "checking dependencies...")
        .collect();
    matches!(
        parse_removal_refusal(&asked.join("\n"), &output.stderr),
        Some(Refusal::Held)
    )
}

/// Exactly the confirmed packages must be gone. Missing: a confirmed name that is still installed. Extra: a package that
/// was there before, is gone, and is not on the list at that version (a hook, a script, a change in between).
fn compare(
    on_event: &mut dyn FnMut(Event),
    confirmed: &[InstalledItem],
    before: &str,
    after: Option<&str>,
) -> Counts {
    let mut counts = Counts::default();
    let Some(after) = after else {
        skipped(on_event, &mut counts);
        return counts;
    };
    counts.removal_check = RemovalCheck::Done;
    let after = installed_versions(after);
    let listed: HashSet<(&str, &str)> = confirmed
        .iter()
        .map(|line| (line.name.as_str(), line.version.as_str()))
        .collect();
    let missing = confirmed
        .iter()
        .filter(|line| after.contains_key(line.name.as_str()))
        .count();
    let extra = installed_versions(before)
        .into_iter()
        .filter(|package| !after.contains_key(package.0) && !listed.contains(package))
        .count();
    counts.incomplete = u32::try_from(missing).unwrap_or(u32::MAX);
    counts.not_listed = u32::try_from(extra).unwrap_or(u32::MAX);
    if counts.incomplete > 0 {
        on_event(Event::Notice(Notice::RemovalIncomplete(counts.incomplete)));
    }
    if counts.not_listed > 0 {
        on_event(Event::Notice(Notice::RemovedNotListed(counts.not_listed)));
    }
    counts
}

/// A check that did not run must never look like a clean pass (question 20).
pub(crate) fn skipped(on_event: &mut dyn FnMut(Event), counts: &mut Counts) {
    counts.removal_check = RemovalCheck::Skipped;
    on_event(Event::Notice(Notice::RemovalCheckSkipped));
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use tidewise_helper_protocol::{Action, Outcome, PROTOCOL_VERSION, Phase, Progress, Request};
    use tidewise_pacman::MachinePaths;

    use super::*;
    use crate::flows::{JobResult, RemovalCheck, run_job};
    use crate::runner::{RunOutput, RunnerError};
    use crate::testing::{Fake, TempDir, ok, out};

    const HELD_OUT: &str =
        include_str!("../../../tests/fixtures/pacman/container/remove-holdpkg.stdout.txt");
    const HELD_ERR: &str =
        include_str!("../../../tests/fixtures/pacman/container/remove-holdpkg.stderr.txt");
    const HELD_PRINT_OUT: &str =
        include_str!("../../../tests/fixtures/pacman/container/remove-holdpkg-print.stdout.txt");
    const HELD_PRINT_ERR: &str =
        include_str!("../../../tests/fixtures/pacman/container/remove-holdpkg-print.stderr.txt");
    const NEEDED_OUT: &str =
        include_str!("../../../tests/fixtures/pacman/container/remove-needed-print.stdout.txt");
    const NEEDED_ERR: &str =
        include_str!("../../../tests/fixtures/pacman/container/remove-needed-print.stderr.txt");

    /// What `pacman -Rs --print` gives for `firefox`: the dependency first, then the target.
    const LIST: &str = "mailcap 2.1.54-2\nfirefox 145.0-1\n";
    const BEFORE: &str = "pacman 7.1.0-1\nfirefox 145.0-1\nmailcap 2.1.54-2\nvim 9.1-1\n";
    const AFTER: &str = "pacman 7.1.0-1\nvim 9.1-1\n";

    fn installed(name: &str, version: &str) -> InstalledItem {
        InstalledItem {
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    /// A removal of `targets` whose confirmed list is `lines` (`name version` each).
    fn removal(targets: &[&str], lines: &str) -> Request {
        Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::Remove(Remove {
                targets: targets.iter().map(|name| name.to_string()).collect(),
                transaction: lines
                    .lines()
                    .map(|line| {
                        let (name, version) = line.split_once(' ').unwrap();
                        installed(name, version)
                    })
                    .collect(),
            }),
        }
    }

    fn firefox() -> Request {
        removal(&["firefox"], LIST)
    }

    /// `-Qq`, `-Qg`, `HoldPkg`, the dry run, `-Q`, the real run, `-Q`, on a machine with no kernel and no display manager.
    fn script(
        print: Result<RunOutput, RunnerError>,
        real: Result<RunOutput, RunnerError>,
        after: &str,
    ) -> Vec<Result<RunOutput, RunnerError>> {
        vec![
            ok("firefox\nmailcap\npacman\nvim\n"),
            ok(""),
            ok("pacman\nglibc\n"),
            print,
            ok(BEFORE),
            real,
            ok(after),
        ]
    }

    fn clean() -> Fake {
        Fake::new(script(ok(LIST), ok(""), AFTER))
    }

    fn go(request: &Request, fake: &mut Fake) -> (JobResult, Vec<Event>) {
        let mut events = Vec::new();
        let result = run_job(request, fake, &mut |event| events.push(event));
        (result, events)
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

    fn refused(refusal: RemovalRefusal) -> Outcome {
        Outcome::Error(ErrorKind::RemovalRefused(refusal))
    }

    fn protected(package: &str, family: ProtectedKind) -> Outcome {
        refused(RemovalRefusal::Protected(ProtectedPackage {
            package: Details::from_raw(package),
            family,
        }))
    }

    fn stopped(reason: StopReason) -> Outcome {
        Outcome::Error(ErrorKind::HelperStopped(reason))
    }

    fn real_run(fake: &Fake) -> bool {
        fake.ran
            .iter()
            .any(|command| matches!(command, PacmanCommand::RealRemove(_)))
    }

    fn dry_run_asked(fake: &Fake) -> bool {
        fake.ran
            .iter()
            .any(|command| matches!(command, PacmanCommand::DryRunRemove(_)))
    }

    /// A machine with one kernel folder and a display manager, under `temp`.
    fn machine(temp: &TempDir) -> MachinePaths {
        let modules = temp.join("modules");
        fs::create_dir_all(modules.join("7.3.8-arch1-1")).unwrap();
        fs::write(modules.join("7.3.8-arch1-1/pkgbase"), "linux\n").unwrap();
        let unit = temp.join("plasmalogin.service");
        fs::write(&unit, "[Unit]\n").unwrap();
        let link = temp.join("display-manager.service");
        symlink(&unit, &link).unwrap();
        MachinePaths {
            modules,
            display_manager: link,
        }
    }

    // ---- the whole job ------------------------------------------------------------------------------------

    #[test]
    fn a_removal_checks_again_as_root_then_removes_and_compares() {
        let mut fake = clean();
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        let names = vec!["firefox".to_string()];
        assert_eq!(
            fake.ran,
            vec![
                PacmanCommand::InstalledNames,
                PacmanCommand::InstalledGroups,
                PacmanCommand::HoldPkg,
                PacmanCommand::DryRunRemove(names.clone()),
                PacmanCommand::ListInstalled,
                PacmanCommand::RealRemove(names),
                PacmanCommand::ListInstalled,
            ]
        );
        assert_eq!(fake.location_asked_after, Some(0));
        assert_eq!(
            fake.cache_folders_asked_after, None,
            "a removal downloads nothing"
        );
        assert!(fake.watched.is_empty());
        assert_eq!(notices(&events), vec![]);
        assert_eq!(result.removal_check, RemovalCheck::Done);
        assert_eq!((result.incomplete, result.not_listed), (0, 0));
        assert_eq!(
            events.first(),
            Some(&Event::Progress(Progress {
                phase: Phase::Checking,
                current: 0,
                total: 2,
            }))
        );
        assert!(events.contains(&Event::Step(Starting::ReadingDetails)));
    }

    #[test]
    fn the_facts_are_read_from_this_machine_by_the_helper_itself() {
        let temp = TempDir::new("facts");
        let paths = machine(&temp);
        let pkgbase = paths.modules.join("7.3.8-arch1-1/pkgbase");
        let unit = fs::canonicalize(&paths.display_manager).unwrap();
        let mut script = script(ok(LIST), ok(""), AFTER);
        script.splice(3..3, [ok("linux\n"), ok("plasma-login-manager\n")]);
        let mut fake = Fake::new(script);
        fake.machine = paths;
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            fake.ran[3..5],
            [
                PacmanCommand::OwnerOf(pkgbase.to_str().unwrap().to_string()),
                PacmanCommand::OwnerOf(unit.to_str().unwrap().to_string()),
            ]
        );
    }

    #[test]
    fn a_held_database_lock_ends_it_before_any_command() {
        let mut fake = clean();
        fake.lock = true;
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Error(ErrorKind::DatabaseLocked));
        assert!(fake.ran.is_empty());
        assert_eq!(fake.location_asked_after, None);
    }

    #[test]
    fn a_moved_database_refuses_before_anything_runs() {
        let mut fake = clean();
        fake.location = ok("/srv/db/\n");
        let (result, _) = go(&firefox(), &mut fake);
        assert!(matches!(
            result.outcome,
            Outcome::Error(ErrorKind::UnsupportedDatabaseLocation(_))
        ));
        assert!(fake.ran.is_empty());
    }

    // ---- the refusals -------------------------------------------------------------------------------------

    #[test]
    fn a_target_that_is_not_installed_is_refused_before_pacmans_dry_run() {
        let mut fake = Fake::new(vec![ok("pacman\nvim\n"), ok("")]);
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, refused(RemovalRefusal::NotInstalled));
        assert_eq!(
            fake.ran,
            vec![
                PacmanCommand::InstalledNames,
                PacmanCommand::InstalledGroups
            ]
        );
    }

    #[test]
    fn a_group_name_alone_is_refused() {
        let mut fake = Fake::new(vec![ok("pacman\nvim\n"), ok("firefox firefox-addon\n")]);
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, refused(RemovalRefusal::GroupName));
        assert!(!dry_run_asked(&fake));
    }

    /// Review 7.4 R-03: installed as a package too, but `-Rs` would take the group if the package went away first.
    #[test]
    fn a_package_named_like_an_installed_group_is_refused() {
        let mut fake = Fake::new(vec![
            ok("firefox\npacman\nvim\n"),
            ok("firefox firefox-addon\n"),
        ]);
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, refused(RemovalRefusal::GroupName));
        assert!(!dry_run_asked(&fake));
        assert!(!real_run(&fake));
    }

    #[test]
    fn a_protected_target_is_refused_before_pacmans_dry_run() {
        for (name, held, family) in [
            ("grub", "pacman\n", ProtectedKind::Bootloader),
            ("base", "pacman\n", ProtectedKind::Core),
            ("kwin", "pacman\n", ProtectedKind::Desktop),
            ("pipewire", "pacman\n", ProtectedKind::Audio),
            ("iwd", "pacman\n", ProtectedKind::Network),
            ("vim", "v*\n", ProtectedKind::Held),
        ] {
            let mut fake = Fake::new(vec![ok(&format!("{name}\n")), ok(""), ok(held)]);
            let (result, _) = go(&removal(&[name], &format!("{name} 1-1\n")), &mut fake);
            assert_eq!(result.outcome, protected(name, family), "{name}");
            assert!(!dry_run_asked(&fake), "{name}");
        }
    }

    #[test]
    fn a_protected_package_pulled_in_by_s_is_refused() {
        let temp = TempDir::new("pulled-in");
        let list = "linux 6.18-1\nfirefox 145.0-1\n";
        let mut fake = Fake::new(vec![
            ok("firefox\nlinux\n"),
            ok(""),
            ok("pacman\n"),
            ok("linux\n"),
            ok("plasma-login-manager\n"),
            ok(list),
        ]);
        fake.machine = machine(&temp);
        let (result, _) = go(&removal(&["firefox"], list), &mut fake);
        assert_eq!(result.outcome, protected("linux", ProtectedKind::Kernel));
        assert!(dry_run_asked(&fake));
        assert!(!real_run(&fake));
    }

    /// What it is, the answers it gets and the machine it reads.
    type Unreadable = (
        &'static str,
        Vec<Result<RunOutput, RunnerError>>,
        Option<MachinePaths>,
    );

    #[test]
    fn a_fact_that_cannot_be_read_refuses_and_runs_no_dry_run() {
        let temp = TempDir::new("unreadable");
        let file = temp.join("a-file");
        fs::write(&file, "x").unwrap();
        let installed = || ok("firefox\nmailcap\n");
        let cases: Vec<Unreadable> = vec![
            (
                "pacman-conf failed",
                vec![installed(), ok(""), out(1, "", "error: x\n")],
                None,
            ),
            (
                "a bad pattern",
                vec![installed(), ok(""), ok("[abc\n")],
                None,
            ),
            (
                "an owner that cannot be told",
                vec![
                    installed(),
                    ok(""),
                    ok("pacman\n"),
                    out(1, "", "error: failed to read\n"),
                ],
                Some(machine(&temp)),
            ),
            (
                "a modules folder that cannot be listed",
                vec![installed(), ok(""), ok("pacman\n")],
                Some(MachinePaths {
                    modules: file.clone(),
                    display_manager: temp.join("none"),
                }),
            ),
        ];
        for (label, script, paths) in cases {
            let mut fake = Fake::new(script);
            if let Some(paths) = paths {
                fake.machine = paths;
            }
            let (result, _) = go(&firefox(), &mut fake);
            assert_eq!(
                result.outcome,
                stopped(StopReason::ProtectedSetUnreadable),
                "{label}"
            );
            assert!(!dry_run_asked(&fake), "{label}");
        }
    }

    #[test]
    fn a_needed_target_is_refused() {
        let mut fake = Fake::new(vec![
            ok("tidewise-dummy-rm2-x\n"),
            ok(""),
            ok("pacman\n"),
            out(1, NEEDED_OUT, NEEDED_ERR),
        ]);
        let request = removal(&["tidewise-dummy-rm2-x"], "tidewise-dummy-rm2-x 1.0-1\n");
        let (result, _) = go(&request, &mut fake);
        assert_eq!(result.outcome, refused(RemovalRefusal::Needed));
        assert!(!real_run(&fake));
    }

    #[test]
    fn the_holdpkg_question_in_the_dry_run_is_a_refusal() {
        let mut fake = Fake::new(vec![
            ok("firefox\n"),
            ok(""),
            ok("pacman\n"),
            out(1, HELD_PRINT_OUT, HELD_PRINT_ERR),
        ]);
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, refused(RemovalRefusal::Held));
        assert!(!real_run(&fake));
    }

    /// It is refused long before; if it got through, pacman answers "no" itself and removes nothing.
    #[test]
    fn the_holdpkg_question_in_the_real_run_is_a_refusal_too() {
        let mut fake = Fake::new(script(ok(LIST), out(1, HELD_OUT, HELD_ERR), BEFORE));
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, refused(RemovalRefusal::Held));
        assert_eq!(notices(&events), vec![Notice::RemovalIncomplete(2)]);
    }

    #[test]
    fn a_dry_run_answer_that_is_not_known_fails_closed() {
        for print in [
            out(1, ":: a new question? [Y/n]\n", ""),
            out(1, "", "error: something new\n"),
            ok("not a list\n"),
            ok("mailcap 2.1.54-2\n"),
        ] {
            let mut fake = Fake::new(vec![ok("firefox\n"), ok(""), ok("pacman\n"), print.clone()]);
            let (result, _) = go(&firefox(), &mut fake);
            assert!(
                matches!(
                    result.outcome,
                    Outcome::Error(ErrorKind::PacmanFailed(_) | ErrorKind::HelperStopped(_))
                ),
                "{print:?}: {:?}",
                result.outcome
            );
            assert!(!real_run(&fake), "{print:?}");
        }
    }

    #[test]
    fn a_dry_run_that_was_cut_short_says_which_way() {
        let cut = |timed_out: bool| {
            Ok(RunOutput {
                exit: (!timed_out).then_some(0),
                stdout: LIST.to_string(),
                stderr: String::new(),
                timed_out,
                truncated: !timed_out,
            })
        };
        for (print, reason) in [
            (cut(true), StopReason::TimedOut),
            (cut(false), StopReason::OutputTooLong),
        ] {
            let mut fake = Fake::new(vec![ok("firefox\n"), ok(""), ok("pacman\n"), print]);
            let (result, _) = go(&firefox(), &mut fake);
            assert_eq!(result.outcome, stopped(reason));
            assert!(!real_run(&fake));
        }
    }

    #[test]
    fn a_dry_run_that_differs_from_the_confirmed_list_is_refused() {
        for (label, found) in [
            ("one more", "mailcap 2.1.54-2\nfirefox 145.0-1\nvim 9.1-1\n"),
            ("one less", "firefox 145.0-1\n"),
            ("another name", "mime-types 2.1.54-2\nfirefox 145.0-1\n"),
            ("another version", "mailcap 2.1.54-2\nfirefox 146.0-1\n"),
        ] {
            let mut fake = Fake::new(vec![ok("firefox\n"), ok(""), ok("pacman\n"), ok(found)]);
            let (result, _) = go(&firefox(), &mut fake);
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::TransactionChanged),
                "{label}"
            );
            assert!(!real_run(&fake), "{label}");
        }
    }

    #[test]
    fn the_same_lines_in_another_order_are_the_same_list() {
        let other = "firefox 145.0-1\nmailcap 2.1.54-2\n";
        let mut fake = Fake::new(script(ok(other), ok(""), AFTER));
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
    }

    // ---- afterwards -----------------------------------------------------------------------------------------

    #[test]
    fn removing_less_than_confirmed_is_a_notice() {
        let after = "pacman 7.1.0-1\nmailcap 2.1.54-2\nvim 9.1-1\n";
        let mut fake = Fake::new(script(ok(LIST), ok(""), after));
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(notices(&events), vec![Notice::RemovalIncomplete(1)]);
        assert_eq!((result.incomplete, result.not_listed), (1, 0));
        // The install counts say nothing about a removal.
        assert_eq!((result.not_installed, result.removed), (0, 0));
    }

    #[test]
    fn removing_more_than_confirmed_is_a_notice() {
        let mut fake = Fake::new(script(ok(LIST), ok(""), "pacman 7.1.0-1\n"));
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(notices(&events), vec![Notice::RemovedNotListed(1)]);
        assert_eq!((result.incomplete, result.not_listed), (0, 1));
    }

    #[test]
    fn both_differences_are_told_the_missing_one_first_and_a_failed_run_is_still_compared() {
        let after = "pacman 7.1.0-1\nmailcap 2.1.54-2\n";
        let mut fake = Fake::new(script(ok(LIST), out(1, "", "error: boom\n"), after));
        let (result, events) = go(&firefox(), &mut fake);
        assert!(matches!(
            result.outcome,
            Outcome::Error(ErrorKind::PacmanFailed(_))
        ));
        assert_eq!(
            notices(&events),
            vec![Notice::RemovalIncomplete(1), Notice::RemovedNotListed(1)]
        );
    }

    /// Review 7.4 R-02: without the list from right before, nothing could be checked afterwards, so nothing is removed.
    /// The install job refuses in the same state.
    #[test]
    fn an_installed_list_that_cannot_be_read_before_the_real_run_removes_nothing() {
        for bad in [
            out(1, "", "error: cannot\n"),
            out(0, BEFORE, "error: could not read the entry of x\n"),
            ok(""),
            Err(RunnerError::Spawn),
        ] {
            let mut script = script(ok(LIST), ok(""), AFTER);
            script[4] = bad.clone();
            let mut fake = Fake::new(script);
            let (result, events) = go(&firefox(), &mut fake);
            assert_eq!(
                result.outcome,
                stopped(StopReason::InstalledListUnreadable),
                "{bad:?}"
            );
            assert!(!real_run(&fake), "{bad:?}");
            assert_eq!(notices(&events), vec![], "{bad:?}");
            assert_eq!(result.removal_check, RemovalCheck::NotRun, "{bad:?}");
        }
    }

    /// Changed between the dry run and the look right before the real run: a package gone, or at another version.
    #[test]
    fn a_confirmed_package_that_is_not_installed_at_its_version_is_a_changed_transaction() {
        for before in [
            "pacman 7.1.0-1\nfirefox 145.0-1\nvim 9.1-1\n",
            "pacman 7.1.0-1\nmailcap 2.1.54-2\n",
            "pacman 7.1.0-1\nfirefox 146.0-1\nmailcap 2.1.54-2\n",
        ] {
            let mut script = script(ok(LIST), ok(""), AFTER);
            script[4] = ok(before);
            let mut fake = Fake::new(script);
            let (result, _) = go(&firefox(), &mut fake);
            assert_eq!(
                result.outcome,
                Outcome::Error(ErrorKind::TransactionChanged),
                "{before:?}"
            );
            assert!(!real_run(&fake), "{before:?}");
        }
    }

    #[test]
    fn an_installed_list_that_cannot_be_read_afterwards_says_the_check_was_skipped() {
        let mut script = script(ok(LIST), ok(""), AFTER);
        script[6] = out(1, "", "error: cannot\n");
        let mut fake = Fake::new(script);
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(notices(&events), vec![Notice::RemovalCheckSkipped]);
        assert_eq!(result.removal_check, RemovalCheck::Skipped);
    }

    #[test]
    fn a_run_that_could_not_be_watched_says_so_and_one_that_never_started_does_not() {
        let mut fake = Fake::new(script(ok(LIST), Err(RunnerError::Io), AFTER));
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::OutputNotRead));
        assert_eq!(notices(&events), vec![Notice::RemovalCheckSkipped]);
        assert_eq!(result.removal_check, RemovalCheck::Skipped);

        let mut fake = Fake::new(script(ok(LIST), Err(RunnerError::Spawn), AFTER));
        let (result, events) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, stopped(StopReason::PacmanNotStarted));
        assert_eq!(notices(&events), vec![]);
        assert_eq!(result.removal_check, RemovalCheck::NotRun);
    }

    // ---- the adapter ----------------------------------------------------------------------------------------

    #[test]
    fn only_the_exact_reads_of_the_list_check_become_commands() {
        let pacman = Path::new("/usr/bin/pacman");
        let conf = Path::new("/usr/bin/pacman-conf");
        let print = ["-Rs", "--print", "--print-format", "%n %v", "--", "vim"];
        for (program, args, command) in [
            (pacman, &["-Qq"][..], PacmanCommand::InstalledNames),
            (pacman, &["-Qg"][..], PacmanCommand::InstalledGroups),
            (conf, &["HoldPkg"][..], PacmanCommand::HoldPkg),
            (
                pacman,
                &["-Qoq", "--", "/usr/lib/modules/a/pkgbase"][..],
                PacmanCommand::OwnerOf("/usr/lib/modules/a/pkgbase".to_string()),
            ),
            (
                pacman,
                &print[..],
                PacmanCommand::DryRunRemove(vec!["vim".to_string()]),
            ),
        ] {
            assert_eq!(command_of(program, args), Some(command), "{args:?}");
        }
        for (program, args) in [
            (pacman, &["-Rs", "--noconfirm", "--", "vim"][..]),
            (
                pacman,
                &["-Rs", "--print", "--print-format", "%n %v", "vim"][..],
            ),
            (
                pacman,
                &["-Rns", "--print", "--print-format", "%n %v", "--", "vim"][..],
            ),
            (
                pacman,
                &["-Rs", "--print", "--print-format", "%n %v", "--"][..],
            ),
            (
                pacman,
                &["-Rs", "--print", "--print-format", "%n %v", "--", "-c"][..],
            ),
            (pacman, &["-Qoq", "--", "relative"][..]),
            (pacman, &["-Qq", "vim"][..]),
            (pacman, &["-Q"][..]),
            (pacman, &["HoldPkg"][..]),
            (conf, &["-Qq"][..]),
            (Path::new("/usr/bin/sh"), &["-Qq"][..]),
        ] {
            assert_eq!(command_of(program, args), None, "{program:?} {args:?}");
        }
    }
}
