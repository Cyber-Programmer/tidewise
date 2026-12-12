//! The removal dry run (WBS 7.2, decision 0021): the exact list a removal would take, or why there is none.
//! Read-only, as the normal user. Nothing here removes anything.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use tidewise_names::{Protected, ProtectedFamily, is_valid_package_name, protected_in};

use crate::run::{PACMAN, check_exit};
use crate::{
    MachinePaths, Need, PacmanError, ParseError, Refusal, RemovalError, RemovalLine, Runner,
    machine_facts_with, parse_optional_for, parse_qq, parse_removal_print, parse_removal_refusal,
};

/// One package of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalItem {
    pub name: String,
    pub version: String,
    /// True: the person picked it. False: it goes too, because nothing else needs it.
    pub picked: bool,
    /// Installed packages that optionally use it and stay behind (the warning names them).
    pub optional_for: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPlan {
    pub items: Vec<RemovalItem>,
}

/// What the dry run found. Only `Listed` can be confirmed. `L` is the form of the list: the app's plan with the optional
/// users, or (for the helper, `removal_list_with`) just the lines pacman printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalCheck<L = RemovalPlan> {
    Listed(L),
    /// Targets that are not installed.
    NotInstalled(Vec<String>),
    /// Targets that name an installed group, whether or not a package has the name too (review 7.4 R-03).
    GroupName(Vec<String>),
    /// Protected packages among the targets or in the list.
    Protected(Vec<Protected>),
    /// Something installed needs a target.
    Needed(Vec<Need>),
    /// pacman stopped at its `HoldPkg` question.
    Held,
}

/// The most targets of one removal. Far more than anybody picks, and safely inside one command line.
const MAX_TARGETS: usize = 2000;

/// The dry run of removing `targets` on this machine.
pub fn removal_dry_run(targets: &[String]) -> Result<RemovalCheck, RemovalError> {
    removal_dry_run_with(&MachinePaths::system(), &crate::run::run, targets)
}

/// The dry run of removing `targets`, with the programs started by `run`: `removal_list_with`, and then the optional
/// users of every listed package.
pub fn removal_dry_run_with(
    paths: &MachinePaths,
    run: &Runner,
    targets: &[String],
) -> Result<RemovalCheck, RemovalError> {
    let lines = match removal_list_with(paths, run, targets)? {
        RemovalCheck::Listed(lines) => lines,
        RemovalCheck::NotInstalled(names) => return Ok(RemovalCheck::NotInstalled(names)),
        RemovalCheck::GroupName(names) => return Ok(RemovalCheck::GroupName(names)),
        RemovalCheck::Protected(found) => return Ok(RemovalCheck::Protected(found)),
        RemovalCheck::Needed(needs) => return Ok(RemovalCheck::Needed(needs)),
        RemovalCheck::Held => return Ok(RemovalCheck::Held),
    };
    let listed: Vec<&str> = lines.iter().map(|line| line.name.as_str()).collect();
    let mut optional_for = optional_users(run, &listed)?;
    let mut items = Vec::with_capacity(lines.len());
    for line in &lines {
        let users = optional_for
            .remove(&line.name)
            .ok_or_else(|| inconsistent("pacman -Qi left a listed package out"))?;
        items.push(RemovalItem {
            picked: targets.contains(&line.name),
            optional_for: users
                .into_iter()
                .filter(|user| !listed.contains(&user.as_str()))
                .collect(),
            name: line.name.clone(),
            version: line.version.clone(),
        });
    }
    Ok(RemovalCheck::Listed(RemovalPlan { items }))
}

/// The list a removal of `targets` would take, or why there is none. Shared with the root helper, which runs it with its
/// own runner and does not need the optional users.
///
/// In the order of decision 0021: the targets are installed packages (`-Qq`) and none is the name of an installed
/// group (`-Qg`), the protected check on the targets (so
/// a `HoldPkg` name never reaches pacman), pacman's dry run, the protected check on the whole list, and only then the
/// optional users. It stops at the first thing that is wrong, and at any fact it cannot read.
pub fn removal_list_with(
    paths: &MachinePaths,
    run: &Runner,
    targets: &[String],
) -> Result<RemovalCheck<Vec<RemovalLine>>, RemovalError> {
    let targets = checked(targets)?;
    if let Some(refused) = refused_names(run, &targets)? {
        return Ok(refused);
    }

    let facts = machine_facts_with(paths, run)?;
    let found = protected_in(&targets, &facts);
    if !found.is_empty() {
        return Ok(RemovalCheck::Protected(found));
    }

    let mut args = vec!["-Rs", "--print", "--print-format", "%n %v", "--"];
    args.extend(&targets);
    let output = run(Path::new(PACMAN), &args)?;
    if output.status.code() == Some(1) {
        let refusal = parse_removal_refusal(
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        );
        match refusal {
            Some(Refusal::Needed(needs)) => return Ok(RemovalCheck::Needed(needs)),
            Some(Refusal::Held) => return Ok(RemovalCheck::Held),
            Some(Refusal::NotFound(names)) => return Ok(RemovalCheck::NotInstalled(names)),
            None => {}
        }
    }
    check_exit(&output)?;
    let lines = parse_removal_print(&String::from_utf8_lossy(&output.stdout))?;
    let listed: Vec<&str> = lines.iter().map(|line| line.name.as_str()).collect();
    if !targets.iter().all(|target| listed.contains(target)) {
        return Err(inconsistent("a target is missing from the removal list"));
    }
    let found = protected_in(&listed, &facts);
    if !found.is_empty() {
        return Ok(RemovalCheck::Protected(found));
    }

    Ok(RemovalCheck::Listed(lines))
}

/// A protected installed package, for the screens that must not offer to remove it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedInstall {
    pub name: String,
    pub family: ProtectedFamily,
    /// It runs the sign-in screen now (`display-manager.service`): no card shows a command that removes it.
    pub sign_in_screen: bool,
}

/// Which of `names` are protected on this machine.
pub fn protection(names: &[String]) -> Result<Vec<ProtectedInstall>, RemovalError> {
    protection_with(&MachinePaths::system(), &crate::run::run, names)
}

/// Which of `names` are protected. A fact that cannot be read is an error, never "nothing is protected".
pub fn protection_with(
    paths: &MachinePaths,
    run: &Runner,
    names: &[String],
) -> Result<Vec<ProtectedInstall>, RemovalError> {
    let facts = machine_facts_with(paths, run)?;
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    Ok(protected_in(&names, &facts)
        .into_iter()
        .map(|found| ProtectedInstall {
            sign_in_screen: facts.display_manager.as_deref() == Some(found.name.as_str()),
            name: found.name,
            family: found.family,
        })
        .collect())
}

/// One orphan, for the list the person ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Orphan {
    pub name: String,
    /// Why it cannot be ticked, if it is protected. A protected orphan is shown and never sent to the dry run.
    pub protected: Option<ProtectedFamily>,
    /// Its name is also an installed group's, so the dry run would refuse it (7.10): no tick either.
    pub group_named: bool,
}

/// The orphans of this machine.
pub fn orphans() -> Result<Vec<Orphan>, RemovalError> {
    orphans_with(&MachinePaths::system(), &crate::run::run)
}

/// The orphans: dependencies no installed package needs or optionally uses (`pacman -Qdtq`, decision 0021; never
/// `-Qdttq`, which also lists the optionally used ones), each with the family that protects it, if one does.
///
/// A fact that cannot be read is an error: an orphan is never shown as free to remove on a guess.
pub fn orphans_with(paths: &MachinePaths, run: &Runner) -> Result<Vec<Orphan>, RemovalError> {
    let names = orphan_names(run)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let facts = machine_facts_with(paths, run)?;
    let listed: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut protected: HashMap<String, ProtectedFamily> = protected_in(&listed, &facts)
        .into_iter()
        .map(|found| (found.name, found.family))
        .collect();
    let group_named = installed_groups_among(&qg(run)?, &listed)?;
    let group_named: HashSet<String> = group_named.into_iter().map(str::to_string).collect();
    Ok(names
        .into_iter()
        .map(|name| Orphan {
            protected: protected.remove(&name),
            group_named: group_named.contains(&name),
            name,
        })
        .collect())
}

/// `pacman -Qdtq`.
fn orphan_names(run: &Runner) -> Result<Vec<String>, RemovalError> {
    let output = run(Path::new(PACMAN), &["-Qdtq"])?;
    // Exit 1 with nothing said is "no orphans" (measured); with words on either stream it is a failure.
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Ok(Vec::new());
    }
    check_exit(&output)?;
    Ok(parse_qq(&String::from_utf8_lossy(&output.stdout))?)
}

/// The targets as package names, each once, in the order given. Refused before any program is started.
fn checked(targets: &[String]) -> Result<Vec<&str>, PacmanError> {
    let refuse = |reason| Err(PacmanError::BadPackageRef { reason });
    if targets.is_empty() {
        return refuse("there is nothing to remove");
    }
    if targets.len() > MAX_TARGETS {
        return refuse("there are too many names");
    }
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for target in targets {
        if !is_valid_package_name(target) {
            return refuse("a name is not a package name");
        }
        if seen.insert(target.as_str()) {
            names.push(target.as_str());
        }
    }
    Ok(names)
}

/// The refusal for targets that are not installed packages or that name an installed group, if there are any.
///
/// A group's name is refused even when a package has it too. pacman would take the package, but if that package went
/// away before the real run, `-Rs` would take every member of the group instead (review 7.4 R-03, decision 0021).
fn refused_names<L>(
    run: &Runner,
    targets: &[&str],
) -> Result<Option<RemovalCheck<L>>, PacmanError> {
    let output = run(Path::new(PACMAN), &["-Qq"])?;
    check_exit(&output)?;
    let installed: HashSet<String> = parse_qq(&String::from_utf8_lossy(&output.stdout))?
        .into_iter()
        .collect();
    let groups = installed_groups_among(&qg(run)?, targets)?;

    let owned = |names: Vec<&str>| names.into_iter().map(str::to_string).collect();
    if !groups.is_empty() {
        return Ok(Some(RemovalCheck::GroupName(owned(groups))));
    }
    let missing: Vec<&str> = targets
        .iter()
        .copied()
        .filter(|target| !installed.contains(*target))
        .collect();
    Ok((!missing.is_empty()).then(|| RemovalCheck::NotInstalled(owned(missing))))
}

/// `pacman -Qg`: every installed group member.
fn qg(run: &Runner) -> Result<String, PacmanError> {
    let output = run(Path::new(PACMAN), &["-Qg"])?;
    check_exit(&output)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The targets that a line of `pacman -Qg` (`group package`) starts with.
///
/// Only that start is looked at: pacman accepts group names that are not package names, and one on an unrelated package
/// must not block every removal (review 7.10 R-01). A wrong match (a group `a b` for the target `a`) refuses; it can
/// never let a group through. A line with no space is not what `-Qg` prints, so it stops the removal.
fn installed_groups_among<'a>(qg: &str, targets: &[&'a str]) -> Result<Vec<&'a str>, PacmanError> {
    if let Some((index, line)) = qg.lines().enumerate().find(|(_, line)| !line.contains(' ')) {
        return Err(ParseError::BadGroupLine {
            line_number: index + 1,
            line: line.to_string(),
        }
        .into());
    }
    let is_group = |target: &str| {
        qg.lines().any(|line| {
            line.strip_prefix(target)
                .is_some_and(|rest| rest.starts_with(' '))
        })
    };
    Ok(targets
        .iter()
        .copied()
        .filter(|target| is_group(target))
        .collect())
}

/// `Optional For` of every listed package, in one `-Qi`.
fn optional_users(
    run: &Runner,
    listed: &[&str],
) -> Result<HashMap<String, Vec<String>>, PacmanError> {
    let mut args = vec!["-Qi", "--"];
    args.extend(listed);
    let output = run(Path::new(PACMAN), &args)?;
    check_exit(&output)?;
    let records = parse_optional_for(&String::from_utf8_lossy(&output.stdout))?;
    Ok(records.into_iter().collect())
}

fn inconsistent(reason: &'static str) -> RemovalError {
    RemovalError::Pacman(PacmanError::Inconsistent { reason })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    macro_rules! fixture {
        ($file:literal) => {
            include_str!(concat!("../../../tests/fixtures/pacman/container/", $file))
        };
    }

    type Answer = (i32, String, String);

    fn ok(stdout: &str) -> Answer {
        (0, stdout.to_string(), String::new())
    }

    fn failed(stdout: &str, stderr: &str) -> Answer {
        (1, stdout.to_string(), stderr.to_string())
    }

    /// The answers of a machine, by the command line. `-Qi` answers with a record per name asked for.
    struct Fake {
        dir: TempDir,
        paths: MachinePaths,
        installed: &'static [&'static str],
        groups: &'static str,
        groups_exit: i32,
        hold: &'static str,
        print: Answer,
        orphans: Answer,
        owner: Answer,
        optional_for: &'static [(&'static str, &'static str)],
        ran: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(installed: &'static [&'static str], print: Answer) -> Self {
            let dir = TempDir::new("removal");
            let paths = MachinePaths {
                modules: dir.path().join("modules"),
                display_manager: dir.path().join("display-manager.service"),
            };
            Self {
                dir,
                paths,
                installed,
                groups: "",
                groups_exit: 0,
                hold: "pacman\nglibc\n",
                print,
                orphans: (1, String::new(), String::new()),
                owner: ok("linux\n"),
                optional_for: &[],
                ran: RefCell::new(Vec::new()),
            }
        }

        fn kernel(&self) {
            let folder = self.paths.modules.join("1.0");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("pkgbase"), "x\n").unwrap();
        }

        fn answer(&self, program: &str, args: &[&str]) -> Answer {
            match (program, args) {
                ("/usr/bin/pacman-conf", ["HoldPkg"]) => ok(self.hold),
                ("/usr/bin/pacman", ["-Qq"]) => ok(&self
                    .installed
                    .iter()
                    .map(|n| format!("{n}\n"))
                    .collect::<String>()),
                ("/usr/bin/pacman", ["-Qg"]) => {
                    (self.groups_exit, self.groups.to_string(), String::new())
                }
                ("/usr/bin/pacman", ["-Qdtq"]) => self.orphans.clone(),
                ("/usr/bin/pacman", ["-Qoq", "--", _]) => self.owner.clone(),
                ("/usr/bin/pacman", ["-Rs", "--print", "--print-format", "%n %v", "--", ..]) => {
                    self.print.clone()
                }
                ("/usr/bin/pacman", ["-Qi", "--", names @ ..]) => ok(&names
                    .iter()
                    .map(|name| {
                        let users = self
                            .optional_for
                            .iter()
                            .find(|(n, _)| n == name)
                            .map_or("None", |(_, users)| users);
                        format!("Name            : {name}\nOptional For    : {users}\n\n")
                    })
                    .collect::<String>()),
                other => panic!("unexpected command {other:?}"),
            }
        }

        fn dry_run(&self, targets: &[&str]) -> Result<RemovalCheck, RemovalError> {
            let targets: Vec<String> = targets.iter().map(|t| t.to_string()).collect();
            self.with(|run| removal_dry_run_with(&self.paths, run, &targets))
        }

        /// Runs `with` against this machine's programs.
        fn with<T>(&self, with: impl FnOnce(&Runner) -> T) -> T {
            with(&|program, args| {
                let program = program.to_str().unwrap();
                self.ran.borrow_mut().push(args.join(" "));
                let (code, stdout, stderr) = self.answer(program, args);
                Ok(Output {
                    status: ExitStatus::from_raw(code << 8),
                    stdout: stdout.into_bytes(),
                    stderr: stderr.into_bytes(),
                })
            })
        }

        /// The first word of every command that ran, in order.
        fn commands(&self) -> Vec<String> {
            self.ran
                .borrow()
                .iter()
                .map(|c| c.split(' ').next().unwrap().to_string())
                .collect()
        }

        fn removal_tried(&self) -> bool {
            self.commands().iter().any(|c| c == "-Rs")
        }
    }

    fn item(name: &str, picked: bool, optional_for: &[&str]) -> RemovalItem {
        RemovalItem {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            picked,
            optional_for: names(optional_for),
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn protected(check: RemovalCheck) -> Vec<(String, ProtectedFamily)> {
        match check {
            RemovalCheck::Protected(found) => {
                found.into_iter().map(|p| (p.name, p.family)).collect()
            }
            other => panic!("expected Protected, got {other:?}"),
        }
    }

    #[test]
    fn the_list_says_what_was_picked_and_what_goes_too_with_the_optional_users_that_stay() {
        // `remove-optional`: `-s` takes a dependency that another package only optionally needs.
        let mut fake = Fake::new(
            &["tidewise-dummy-rm3b-top", "tidewise-dummy-rm3b-dep"],
            ok(fixture!("remove-optional.print.stdout.txt")),
        );
        // The picked package optionally uses the dependency too, but it is going: no warning about it.
        fake.optional_for = &[(
            "tidewise-dummy-rm3b-dep",
            "tidewise-dummy-rm3b-other  tidewise-dummy-rm3b-top",
        )];
        assert_eq!(
            fake.dry_run(&["tidewise-dummy-rm3b-top"]).unwrap(),
            RemovalCheck::Listed(RemovalPlan {
                items: vec![
                    item("tidewise-dummy-rm3b-top", true, &[]),
                    item(
                        "tidewise-dummy-rm3b-dep",
                        false,
                        &["tidewise-dummy-rm3b-other"]
                    ),
                ]
            })
        );
        assert_eq!(fake.commands(), ["-Qq", "-Qg", "HoldPkg", "-Rs", "-Qi"]);
        assert_eq!(
            fake.ran.borrow()[3],
            "-Rs --print --print-format %n %v -- tidewise-dummy-rm3b-top"
        );
    }

    #[test]
    fn a_target_that_is_not_installed_stops_before_pacmans_dry_run() {
        let fake = Fake::new(&["vlc"], ok(""));
        assert_eq!(
            fake.dry_run(&["vlc", "nosuch"]).unwrap(),
            RemovalCheck::NotInstalled(names(&["nosuch"]))
        );
        assert_eq!(fake.commands(), ["-Qq", "-Qg"]);
    }

    #[test]
    fn a_group_name_is_refused_and_so_is_a_package_of_the_same_name() {
        let mut fake = Fake::new(&["a", "b"], ok("a 1.0-1\n"));
        fake.groups = "tools a\ntools b\na b\n";
        assert_eq!(
            fake.dry_run(&["tools"]).unwrap(),
            RemovalCheck::GroupName(names(&["tools"]))
        );
        // `a` is installed and pacman would take the package (finding 5), but if the package went away first, `-Rs`
        // would take the whole group `a` (review 7.4 R-03).
        assert_eq!(
            fake.dry_run(&["a"]).unwrap(),
            RemovalCheck::GroupName(names(&["a"]))
        );
        // Only the names that are groups are named, also next to a name that is not installed.
        assert_eq!(
            fake.dry_run(&["b", "a", "nosuch"]).unwrap(),
            RemovalCheck::GroupName(names(&["a"]))
        );
        assert!(!fake.removal_tried());
    }

    #[test]
    fn the_installed_groups_are_read_even_when_every_target_is_installed() {
        let mut fake = Fake::new(&["a", "b"], ok("a 1.0-1\n"));
        fake.groups = "a b\n";
        fake.dry_run(&["a"]).unwrap();
        assert_eq!(fake.commands(), ["-Qq", "-Qg"]);
    }

    #[test]
    fn an_unreadable_group_list_stops_before_pacmans_dry_run() {
        let mut fake = Fake::new(&["a"], ok("a 1.0-1\n"));
        fake.groups = "one-word-only\n";
        assert!(fake.dry_run(&["a"]).is_err(), "{:?}", fake.commands());
        assert!(!fake.removal_tried(), "{:?}", fake.commands());
    }

    /// Review 7.10 R-01: pacman accepts group names that are not package names. One on an unrelated package is not
    /// this removal's business.
    #[test]
    fn an_odd_group_name_elsewhere_blocks_no_removal() {
        let mut fake = Fake::new(&["a"], ok("a 1.0-1\n"));
        fake.groups = "My Tools tw-odd\ntools:extra tw-odd\n";
        assert!(matches!(
            fake.dry_run(&["a"]).unwrap(),
            RemovalCheck::Listed(_)
        ));
    }

    /// Only the start of a line is looked at, so a group `a b` also counts for the target `a`. A wrong match of this
    /// kind refuses a removal; it can never let one through.
    #[test]
    fn a_line_that_starts_like_a_target_refuses_and_never_allows() {
        let mut fake = Fake::new(&["a"], ok("a 1.0-1\n"));
        fake.groups = "a b tw-odd\n";
        assert_eq!(
            fake.dry_run(&["a"]).unwrap(),
            RemovalCheck::GroupName(names(&["a"]))
        );
        assert!(!fake.removal_tried());
    }

    /// Review 7.10 R-02: a failed `-Qg` with nothing on stdout must never read as "no groups".
    #[test]
    fn a_group_read_that_fails_stops_before_pacmans_dry_run() {
        let mut fake = Fake::new(&["a"], ok("a 1.0-1\n"));
        fake.groups_exit = 1;
        assert!(fake.dry_run(&["a"]).is_err(), "{:?}", fake.commands());
        assert!(!fake.removal_tried(), "{:?}", fake.commands());
    }

    #[test]
    fn a_protected_target_never_reaches_pacmans_dry_run() {
        let fake = Fake::new(&["pacman", "vlc"], ok(""));
        assert_eq!(
            protected(fake.dry_run(&["vlc", "pacman"]).unwrap()),
            vec![("pacman".to_string(), ProtectedFamily::Core)]
        );
        assert!(!fake.removal_tried());
    }

    #[test]
    fn a_protected_package_that_s_pulls_in_refuses_the_whole_removal() {
        // `protected-pulled-in`: the kernel was installed as a dependency of the picked package.
        let mut fake = Fake::new(
            &["tidewise-dummy-rm-innocent", "tidewise-dummy-rm-kernel"],
            ok(fixture!("protected-pulled-in.stdout.txt")),
        );
        fake.kernel();
        fake.owner = ok("tidewise-dummy-rm-kernel\n");
        assert_eq!(
            protected(fake.dry_run(&["tidewise-dummy-rm-innocent"]).unwrap()),
            vec![(
                "tidewise-dummy-rm-kernel".to_string(),
                ProtectedFamily::Kernel
            )]
        );
        assert!(!fake.commands().contains(&"-Qi".to_string()));
    }

    #[test]
    fn pacmans_three_refusals_are_told_apart() {
        let needed = Fake::new(
            &["tidewise-dummy-rm2-x"],
            failed(
                fixture!("remove-needed-print.stdout.txt"),
                fixture!("remove-needed-print.stderr.txt"),
            ),
        );
        match needed.dry_run(&["tidewise-dummy-rm2-x"]).unwrap() {
            RemovalCheck::Needed(needs) => {
                assert_eq!(needs[0].required_by, "tidewise-dummy-rm2-y")
            }
            other => panic!("{other:?}"),
        }
        let held = Fake::new(
            &["tidewise-dummy-rm4-top"],
            failed(
                fixture!("remove-holdpkg-print.stdout.txt"),
                fixture!("remove-holdpkg-print.stderr.txt"),
            ),
        );
        assert_eq!(
            held.dry_run(&["tidewise-dummy-rm4-top"]).unwrap(),
            RemovalCheck::Held
        );
        // Removed by someone else between `-Qq` and the dry run.
        let gone = Fake::new(
            &["tidewise-dummy-rm11-nosuch"],
            failed("", fixture!("remove-not-installed.stderr.txt")),
        );
        assert_eq!(
            gone.dry_run(&["tidewise-dummy-rm11-nosuch"]).unwrap(),
            RemovalCheck::NotInstalled(names(&["tidewise-dummy-rm11-nosuch"]))
        );
    }

    #[test]
    fn any_other_answer_of_the_dry_run_is_a_failure_with_pacmans_words() {
        for (code, stdout) in [(1, ""), (2, "a 1.0-1\n")] {
            let fake = Fake::new(
                &["a"],
                (code, stdout.to_string(), "error: odd\n".to_string()),
            );
            match fake.dry_run(&["a"]) {
                Err(RemovalError::Pacman(PacmanError::Failed { stderr, .. })) => {
                    assert_eq!(stderr, "error: odd")
                }
                other => panic!("{other:?}"),
            }
        }
        // A list that lacks a target cannot be the list of this removal.
        for print in ["", "b 1.0-1\n"] {
            let fake = Fake::new(&["a", "b"], ok(print));
            assert!(
                matches!(
                    fake.dry_run(&["a"]),
                    Err(RemovalError::Pacman(PacmanError::Inconsistent { .. }))
                ),
                "{print:?}"
            );
        }
    }

    #[test]
    fn names_that_are_not_package_names_start_no_program() {
        let long: Vec<String> = (0..10_000).map(|n| format!("p{n}")).collect();
        let long: Vec<&str> = long.iter().map(String::as_str).collect();
        for targets in [
            &[][..],
            &["--force"],
            &["--"],
            &["../a"],
            &["*"],
            &["/usr/bin/a"],
            &["a\0"],
            &["расman"],
            &[""],
            &["a", "-Rns"],
            &long[..],
        ] {
            let fake = Fake::new(&["a"], ok("a 1.0-1\n"));
            assert!(
                matches!(
                    fake.dry_run(targets),
                    Err(RemovalError::Pacman(PacmanError::BadPackageRef { .. }))
                ),
                "{:?}",
                targets.first()
            );
            assert!(fake.ran.borrow().is_empty());
        }
    }

    #[test]
    fn a_target_given_twice_is_sent_once() {
        let fake = Fake::new(&["a"], ok("a 1.0-1\n"));
        fake.dry_run(&["a", "a"]).unwrap();
        assert!(fake.ran.borrow()[3].ends_with("-- a"));
    }

    /// The facts are never taken as "nothing is protected": no dry run, no list.
    #[test]
    fn a_fact_that_cannot_be_read_stops_before_pacmans_dry_run() {
        let mut bad_hold = Fake::new(&["a"], ok("a 1.0-1\n"));
        bad_hold.hold = "pacman\n[abc\n";

        let mut bad_owner = Fake::new(&["a"], ok("a 1.0-1\n"));
        bad_owner.kernel();
        bad_owner.owner = ok("linux\nlinux-lts\n");

        let mut failed_owner = Fake::new(&["a"], ok("a 1.0-1\n"));
        failed_owner.kernel();
        failed_owner.owner = failed("", "error: failed to read file\n");

        let bad_link = Fake::new(&["a"], ok("a 1.0-1\n"));
        symlink(
            &bad_link.paths.display_manager,
            &bad_link.paths.display_manager,
        )
        .unwrap();

        let mut bad_modules = Fake::new(&["a"], ok("a 1.0-1\n"));
        let file = bad_modules.dir.path().join("a-file");
        fs::write(&file, "x").unwrap();
        bad_modules.paths.modules = file;

        for fake in [bad_hold, bad_owner, failed_owner, bad_link, bad_modules] {
            assert!(fake.dry_run(&["a"]).is_err(), "{:?}", fake.commands());
            assert!(!fake.removal_tried(), "{:?}", fake.commands());
        }
    }

    fn orphan(name: &str, protected: Option<ProtectedFamily>) -> Orphan {
        Orphan {
            name: name.to_string(),
            protected,
            group_named: false,
        }
    }

    fn orphans_of(fake: &Fake) -> Result<Vec<Orphan>, RemovalError> {
        fake.with(|run| orphans_with(&fake.paths, run))
    }

    #[test]
    fn orphans_are_what_qdtq_lists_and_nothing_at_all_means_none() {
        let mut fake = Fake::new(&[], ok(""));
        assert_eq!(orphans_of(&fake).unwrap(), vec![]);
        // Nothing to mark, so no fact is read.
        assert_eq!(fake.commands(), ["-Qdtq"]);
        fake.orphans = ok("a\nb\n");
        assert_eq!(
            orphans_of(&fake).unwrap(),
            vec![orphan("a", None), orphan("b", None)]
        );
    }

    #[test]
    fn what_real_pacman_printed_for_an_orphan_is_read() {
        let mut fake = Fake::new(&[], ok(""));
        fake.orphans = ok(fixture!("orphans-qdtq.txt"));
        assert_eq!(
            orphans_of(&fake).unwrap(),
            vec![orphan("tidewise-dummy-rm7-orphan", None)]
        );
    }

    #[test]
    fn a_protected_orphan_is_listed_with_its_family() {
        let mut fake = Fake::new(&[], ok(""));
        fake.kernel();
        fake.owner = ok("old-kernel\n");
        fake.hold = "my-*\n";
        fake.orphans = ok("a\npipewire-alsa\nold-kernel\nmy-tool\n");
        assert_eq!(
            orphans_of(&fake).unwrap(),
            vec![
                orphan("a", None),
                orphan("pipewire-alsa", Some(ProtectedFamily::Audio)),
                orphan("old-kernel", Some(ProtectedFamily::Kernel)),
                orphan("my-tool", Some(ProtectedFamily::Held)),
            ]
        );
    }

    #[test]
    fn a_protected_orphan_does_not_block_the_dry_run_of_the_others() {
        let mut fake = Fake::new(&["a", "b", "pipewire-alsa"], ok("a 1.0-1\nb 1.0-1\n"));
        fake.orphans = ok("a\npipewire-alsa\nb\n");
        // What the app sends when every orphan that can be ticked is ticked.
        let ticked: Vec<String> = orphans_of(&fake)
            .unwrap()
            .into_iter()
            .filter(|o| o.protected.is_none())
            .map(|o| o.name)
            .collect();
        let ticked: Vec<&str> = ticked.iter().map(String::as_str).collect();
        assert_eq!(
            fake.dry_run(&ticked).unwrap(),
            RemovalCheck::Listed(RemovalPlan {
                items: vec![item("a", true, &[]), item("b", true, &[])]
            })
        );
        assert!(fake.ran.borrow().iter().any(|c| c.ends_with("-- a b")));
    }

    #[test]
    fn orphans_are_never_shown_as_unprotected_when_a_fact_cannot_be_read() {
        let mut fake = Fake::new(&[], ok(""));
        fake.orphans = ok("a\n");
        fake.hold = "[abc\n";
        assert!(orphans_of(&fake).is_err());
    }

    #[test]
    fn a_failing_or_unreadable_qdtq_is_an_error_never_no_orphans() {
        for answer in [
            failed("", "error: could not open database\n"),
            failed("a\n", ""),
            (2, String::new(), String::new()),
            ok("-a\n"),
        ] {
            let mut fake = Fake::new(&[], ok(""));
            fake.orphans = answer.clone();
            assert!(orphans_of(&fake).is_err(), "{answer:?}");
        }
    }

    #[test]
    fn an_orphan_named_like_an_installed_group_is_marked() {
        let mut fake = Fake::new(&[], ok(""));
        fake.orphans = ok("a\nb\n");
        fake.groups = "a member\na a\n";
        let mut marked = orphan("a", None);
        marked.group_named = true;
        assert_eq!(orphans_of(&fake).unwrap(), vec![marked, orphan("b", None)]);
    }

    #[test]
    fn orphans_are_not_listed_when_the_groups_cannot_be_read() {
        let mut fake = Fake::new(&[], ok(""));
        fake.orphans = ok("a\n");
        fake.groups_exit = 1;
        assert!(orphans_of(&fake).is_err());
    }

    #[test]
    fn protection_names_each_family_and_the_sign_in_screen() {
        let mut fake = Fake::new(&[], ok(""));
        fake.owner = ok("greetd\n");
        let unit = fake.dir.path().join("greetd.service");
        fs::write(&unit, "[Unit]\n").unwrap();
        symlink(&unit, &fake.paths.display_manager).unwrap();
        let asked = names(&["vim", "pipewire", "greetd", "plasma-desktop", "base"]);
        let found = fake
            .with(|run| protection_with(&fake.paths, run, &asked))
            .unwrap();
        let found: Vec<(&str, ProtectedFamily, bool)> = found
            .iter()
            .map(|p| (p.name.as_str(), p.family, p.sign_in_screen))
            .collect();
        assert_eq!(
            found,
            [
                ("pipewire", ProtectedFamily::Audio, false),
                ("greetd", ProtectedFamily::Desktop, true),
                ("plasma-desktop", ProtectedFamily::Desktop, false),
                ("base", ProtectedFamily::Core, false),
            ]
        );
    }

    #[test]
    fn protection_that_cannot_be_read_is_an_error() {
        let mut fake = Fake::new(&[], ok(""));
        fake.hold = "[abc\n";
        let asked = names(&["vim"]);
        assert!(
            fake.with(|run| protection_with(&fake.paths, run, &asked))
                .is_err()
        );
    }
}
