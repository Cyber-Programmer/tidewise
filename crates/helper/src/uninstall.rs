//! The removal job (decision 0021, golden rules 5, 8 and 10; threat T-29). Not `removal.rs`, which is the helper's one
//! way to delete a work file of its own.

use std::path::Path;

use tidewise_helper_protocol::{ErrorKind, Event, Remove};

use crate::flows::{Counts, Step};
use crate::pacman_args::PacmanCommand;
use crate::runner::Runner;

pub(crate) fn remove_job(
    _remove: &Remove,
    _runner: &mut dyn Runner,
    _on_event: &mut dyn FnMut(Event),
    _not_shown: &mut u32,
) -> (Step, Counts) {
    (Err(ErrorKind::ActionNotSupported), Counts::default())
}

/// The read the shared list check asks for, as one of the helper's own commands.
fn command_of(_program: &Path, _arguments: &[&str]) -> Option<PacmanCommand> {
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use tidewise_helper_protocol::{
        Action, Details, InstalledItem, Notice, Outcome, PROTOCOL_VERSION, Phase, Progress,
        ProtectedKind, ProtectedPackage, RemovalRefusal, Request, Step as Starting, StopReason,
    };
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

    /// `-Qq`, `HoldPkg`, the dry run, `-Q`, the real run, `-Q`, on a machine with no kernel and no display manager.
    fn script(
        print: Result<RunOutput, RunnerError>,
        real: Result<RunOutput, RunnerError>,
        after: &str,
    ) -> Vec<Result<RunOutput, RunnerError>> {
        vec![
            ok("firefox\nmailcap\npacman\nvim\n"),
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
        script.splice(2..2, [ok("linux\n"), ok("plasma-login-manager\n")]);
        let mut fake = Fake::new(script);
        fake.machine = paths;
        let (result, _) = go(&firefox(), &mut fake);
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(
            fake.ran[2..4],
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
            let mut fake = Fake::new(vec![ok(&format!("{name}\n")), ok(held)]);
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

    #[test]
    fn a_fact_that_cannot_be_read_refuses_and_runs_no_dry_run() {
        let temp = TempDir::new("unreadable");
        let file = temp.join("a-file");
        fs::write(&file, "x").unwrap();
        let installed = || ok("firefox\nmailcap\n");
        let cases: Vec<(
            &str,
            Vec<Result<RunOutput, RunnerError>>,
            Option<MachinePaths>,
        )> = vec![
            (
                "pacman-conf failed",
                vec![installed(), out(1, "", "error: x\n")],
                None,
            ),
            ("a bad pattern", vec![installed(), ok("[abc\n")], None),
            (
                "an owner that cannot be told",
                vec![
                    installed(),
                    ok("pacman\n"),
                    out(1, "", "error: failed to read\n"),
                ],
                Some(machine(&temp)),
            ),
            (
                "a modules folder that cannot be listed",
                vec![installed(), ok("pacman\n")],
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
            let mut fake = Fake::new(vec![ok("firefox\n"), ok("pacman\n"), print.clone()]);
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
            let mut fake = Fake::new(vec![ok("firefox\n"), ok("pacman\n"), print]);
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
            let mut fake = Fake::new(vec![ok("firefox\n"), ok("pacman\n"), ok(found)]);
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

    /// Removed, but not at the version that was confirmed: what went is not what the person saw.
    #[test]
    fn a_removed_package_at_another_version_was_not_on_the_list() {
        let before = "pacman 7.1.0-1\nfirefox 146.0-1\nmailcap 2.1.54-2\n";
        let mut script = script(ok(LIST), ok(""), "pacman 7.1.0-1\n");
        script[3] = ok(before);
        let mut fake = Fake::new(script);
        let (_, events) = go(&firefox(), &mut fake);
        assert_eq!(notices(&events), vec![Notice::RemovedNotListed(1)]);
    }

    #[test]
    fn a_list_that_cannot_be_read_says_the_check_was_skipped() {
        for at in [3, 5] {
            let mut script = script(ok(LIST), ok(""), AFTER);
            script[at] = out(1, "", "error: cannot\n");
            let mut fake = Fake::new(script);
            let (result, events) = go(&firefox(), &mut fake);
            assert_eq!(result.outcome, Outcome::Ok, "{at}");
            assert_eq!(notices(&events), vec![Notice::RemovalCheckSkipped], "{at}");
            assert_eq!(result.removal_check, RemovalCheck::Skipped, "{at}");
        }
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
