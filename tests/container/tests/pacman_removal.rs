//! What real `pacman -R` does (WBS 7.6), measured before any removal code is written. Decision 0021 is built on these.
//! Each test is one finding and pins what pacman printed to a fixture in `tests/fixtures/pacman/container/`.
//!
//! "As nobody" means through `setpriv --no-new-privs`, as the app's read side starts pacman. `-R --print` downloads
//! nothing, so the `no-new-privileges` flag that `run.sh` sets for this file changes nothing about it.
//!
//! Test names start with `rm_measure_` so `run.sh rm_measure -- --nocapture` picks exactly these.
//!
//! Real pacman, inside the Tidewise test container only (`tests/container/run.sh`).

use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

use tidewise_helper::output::removed_names;

mod common;
use common::*;

/// The dry run the read side would run, without the targets.
const DRY_RUN: [&str; 4] = ["-Rs", "--print", "--print-format", "%n %v"];

fn dry_run(targets: &[&str]) -> Said {
    let mut args = DRY_RUN.to_vec();
    args.push("--");
    args.extend(targets);
    pacman_as_nobody(&args)
}

fn remove(flags: &str, targets: &[&str]) -> Said {
    let mut args = vec![flags, "--noconfirm", "--"];
    args.extend(targets);
    run_pacman(&args)
}

fn start() {
    assert_inside_the_test_container();
    remove_measurement_packages();
}

fn installed(name: &str) -> bool {
    installed_version(name).is_some()
}

fn pkg(name: &str) -> Dummy<'_> {
    Dummy {
        name,
        ..Dummy::default()
    }
}

/// The `Required By` words of `pacman -Qi`.
fn required_by(name: &str) -> Vec<String> {
    let info = pacman_stdout(&["-Qi", "--", name]);
    let line = info
        .lines()
        .find(|line| line.starts_with("Required By"))
        .unwrap();
    let (_, value) = line.split_once(':').unwrap();
    value.split_whitespace().map(str::to_string).collect()
}

macro_rules! fixture {
    ($file:literal) => {
        include_str!(concat!("../../fixtures/pacman/container/", $file))
    };
}

// ---- 1: the dry run as an ordinary user -------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_01_the_dry_run_works_as_nobody_and_changes_nothing() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm1-lib")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm1-app",
            depends: &["tidewise-dummy-rm1-lib"],
            ..Dummy::default()
        }],
    );
    let db = fs::metadata("/var/lib/pacman").unwrap();
    let before = snapshot();

    let ran = dry_run(&["tidewise-dummy-rm1-app"]);
    let after = snapshot();

    let mut pins = Pins::default();
    pins.pin(
        "remove-print.stdout.txt",
        fixture!("remove-print.stdout.txt"),
        &ran.stdout,
    );
    assert_eq!((ran.code, ran.stderr.as_str()), (0, ""));
    // nobody cannot create anything in the database folder, so a run that worked took no lock there.
    assert_eq!((db.uid(), db.mode() & 0o022), (0, 0));
    assert!(!Path::new("/var/lib/pacman/db.lck").exists());
    let changed: Vec<String> = differences(&before, &after)
        .into_iter()
        .filter(|path| !path.starts_with("/tmp"))
        .collect();
    assert_eq!(changed, Vec::<String>::new());
    pins.assert_unchanged();
}

/// The same with a lock in the database folder pacman is given: a folder of our own whose `local` and `sync` are
/// links to the real ones, so pacman's real lock is never made.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_01b_the_dry_run_ignores_a_lock_in_its_database_folder() {
    start();
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm1b")]);
    let folder = "/tmp/tidewise-rm-dbpath";
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder).unwrap();
    symlink("/var/lib/pacman/local", format!("{folder}/local")).unwrap();
    symlink("/var/lib/pacman/sync", format!("{folder}/sync")).unwrap();
    fs::write(format!("{folder}/db.lck"), b"").unwrap();

    let ran = pacman_as_nobody(&[
        "-Rs",
        "--print",
        "--print-format",
        "%n %v",
        "--dbpath",
        folder,
        "--",
        "tidewise-dummy-rm1b",
    ]);

    assert_eq!(
        (ran.code, ran.stdout.as_str(), ran.stderr.as_str()),
        (0, "tidewise-dummy-rm1b 1.0-1\n", "")
    );
}

/// Review 7.4 R-03: `local/<name>` is no way to say "the package, never the group". pacman takes the prefix off and,
/// with the package gone, removes every member of the group of that name. So the helper passes plain names.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_05c_the_local_prefix_still_falls_back_to_a_group() {
    start();
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm5b-member",
            groups: &["tidewise-dummy-rm5b"],
            ..Dummy::default()
        }],
    );

    let ran = remove("-Rs", &["local/tidewise-dummy-rm5b"]);

    assert_eq!(ran.code, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(!installed("tidewise-dummy-rm5b-member"));
}

// ---- 2: a target another package needs --------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_02_a_needed_target_is_refused_and_the_message_names_who_needs_it() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm2-x")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm2-y",
            depends: &["tidewise-dummy-rm2-x"],
            ..Dummy::default()
        }],
    );
    let list = package_list();

    let print = dry_run(&["tidewise-dummy-rm2-x"]);
    let real = remove("-Rs", &["tidewise-dummy-rm2-x"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-needed-print.stdout.txt",
        fixture!("remove-needed-print.stdout.txt"),
        &print.stdout,
    );
    pins.pin(
        "remove-needed-print.stderr.txt",
        fixture!("remove-needed-print.stderr.txt"),
        &print.stderr,
    );
    pins.pin(
        "remove-needed.stdout.txt",
        fixture!("remove-needed.stdout.txt"),
        &real.stdout,
    );
    pins.pin(
        "remove-needed.stderr.txt",
        fixture!("remove-needed.stderr.txt"),
        &real.stderr,
    );
    assert_eq!((print.code, real.code), (1, 1));
    assert_eq!(package_list(), list);
    let said = format!("{}{}", print.stdout, print.stderr);
    assert!(said.contains("removing tidewise-dummy-rm2-x breaks dependency 'tidewise-dummy-rm2-x' required by tidewise-dummy-rm2-y"));
    assert_eq!(
        required_by("tidewise-dummy-rm2-x"),
        ["tidewise-dummy-rm2-y"]
    );
    pins.assert_unchanged();
}

/// A dependency on a `provides` name: the message names that name, not the package the user picked.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_02b_a_dependency_on_a_provided_name_is_named_by_that_name() {
    start();
    install_dummies(
        "--asexplicit",
        &[
            Dummy {
                name: "tidewise-dummy-rm2b-x",
                provides: &["tidewise-dummy-rm2b-virtual"],
                ..Dummy::default()
            },
            Dummy {
                name: "tidewise-dummy-rm2b-y",
                depends: &["tidewise-dummy-rm2b-virtual"],
                ..Dummy::default()
            },
        ],
    );

    let ran = dry_run(&["tidewise-dummy-rm2b-x"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-needed-provides.stdout.txt",
        fixture!("remove-needed-provides.stdout.txt"),
        &ran.stdout,
    );
    pins.pin(
        "remove-needed-provides.stderr.txt",
        fixture!("remove-needed-provides.stderr.txt"),
        &ran.stderr,
    );
    assert_eq!(ran.code, 1);
    let said = format!("{}{}", ran.stdout, ran.stderr);
    assert!(said.contains("removing tidewise-dummy-rm2b-x breaks dependency 'tidewise-dummy-rm2b-virtual' required by tidewise-dummy-rm2b-y"));
    assert_eq!(
        required_by("tidewise-dummy-rm2b-x"),
        ["tidewise-dummy-rm2b-y"]
    );
    pins.assert_unchanged();
}

/// "Required By" can list more than the refusal does, as the VM showed for wireplumber: K asks for a name that both the
/// target (by `provides`) and a package of that name satisfy. Removing the target breaks the package, not K.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_02c_required_by_can_name_packages_the_removal_would_not_break() {
    start();
    install_dummies(
        "--asexplicit",
        &[
            Dummy {
                name: "tidewise-dummy-rm2c-x",
                provides: &["tidewise-dummy-rm2c-manager"],
                ..Dummy::default()
            },
            Dummy {
                name: "tidewise-dummy-rm2c-manager",
                depends: &["tidewise-dummy-rm2c-x"],
                ..Dummy::default()
            },
            Dummy {
                name: "tidewise-dummy-rm2c-k",
                depends: &["tidewise-dummy-rm2c-manager"],
                ..Dummy::default()
            },
        ],
    );

    let ran = dry_run(&["tidewise-dummy-rm2c-x"]);

    assert_eq!(
        required_by("tidewise-dummy-rm2c-x"),
        ["tidewise-dummy-rm2c-k", "tidewise-dummy-rm2c-manager"]
    );
    assert_eq!(ran.code, 1);
    assert_eq!(
        ran.stdout,
        ":: removing tidewise-dummy-rm2c-x breaks dependency 'tidewise-dummy-rm2c-x' required by tidewise-dummy-rm2c-manager\n"
    );
}

// ---- 3: what -s pulls in ----------------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_03_s_takes_unneeded_dependencies_and_keeps_explicit_ones() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm3-dep")]);
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm3-kept")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm3-top",
            depends: &["tidewise-dummy-rm3-dep", "tidewise-dummy-rm3-kept"],
            ..Dummy::default()
        }],
    );

    let ran = dry_run(&["tidewise-dummy-rm3-top"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-recursive.stdout.txt",
        fixture!("remove-recursive.stdout.txt"),
        &ran.stdout,
    );
    assert_eq!((ran.code, ran.stderr.as_str()), (0, ""));
    assert!(ran.stdout.contains("tidewise-dummy-rm3-dep "));
    assert!(!ran.stdout.contains("tidewise-dummy-rm3-kept "));
    pins.assert_unchanged();
}

/// A dependency that a third package only lists as optional: -s removes it all the same. Only the real run warns; the
/// dry run is silent, so whoever builds the confirm screen has to ask `-Qi` "Optional For".
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_03b_s_removes_a_dependency_another_package_only_optionally_needs() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm3b-dep")]);
    install_dummies(
        "--asexplicit",
        &[
            Dummy {
                name: "tidewise-dummy-rm3b-top",
                depends: &["tidewise-dummy-rm3b-dep"],
                ..Dummy::default()
            },
            Dummy {
                name: "tidewise-dummy-rm3b-other",
                optdepends: &["tidewise-dummy-rm3b-dep: for a test"],
                ..Dummy::default()
            },
        ],
    );

    let optional_for = pacman_stdout(&["-Qi", "--", "tidewise-dummy-rm3b-dep"]);
    let print = dry_run(&["tidewise-dummy-rm3b-top"]);
    let real = remove("-Rs", &["tidewise-dummy-rm3b-top"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-optional.print.stdout.txt",
        fixture!("remove-optional.print.stdout.txt"),
        &print.stdout,
    );
    pins.pin(
        "remove-optional.stdout.txt",
        fixture!("remove-optional.stdout.txt"),
        &real.stdout,
    );
    pins.pin(
        "remove-optional.stderr.txt",
        fixture!("remove-optional.stderr.txt"),
        &real.stderr,
    );
    assert_eq!((print.code, real.code), (0, 0));
    assert!(
        !installed("tidewise-dummy-rm3b-dep"),
        "removed although optionally needed"
    );
    assert!(!installed("tidewise-dummy-rm3b-top"));
    assert!(!print.stdout.contains("optionally") && print.stderr.is_empty());
    assert!(
        real.stdout
            .contains("tidewise-dummy-rm3b-other optionally requires tidewise-dummy-rm3b-dep")
    );
    assert!(
        optional_for
            .lines()
            .any(|line| line.starts_with("Optional For")
                && line.ends_with(": tidewise-dummy-rm3b-other"))
    );
    pins.assert_unchanged();
}

// ---- 4: HoldPkg -------------------------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_04a_holdpkg_is_pacman_and_glibc_and_removing_pacman_is_refused() {
    start();
    let hold = pacman_config(&["HoldPkg"]);
    let print = dry_run(&["pacman"]);
    assert_eq!(
        print.code, 1,
        "a removable pacman must not be tried for real"
    );
    let real = remove("-R", &["pacman"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-pacman-print.stdout.txt",
        fixture!("remove-pacman-print.stdout.txt"),
        &print.stdout,
    );
    pins.pin(
        "remove-pacman-print.stderr.txt",
        fixture!("remove-pacman-print.stderr.txt"),
        &print.stderr,
    );
    pins.pin(
        "remove-pacman.stdout.txt",
        fixture!("remove-pacman.stdout.txt"),
        &real.stdout,
    );
    pins.pin(
        "remove-pacman.stderr.txt",
        fixture!("remove-pacman.stderr.txt"),
        &real.stderr,
    );
    assert_eq!(hold, "pacman\nglibc\n");
    assert_eq!(real.code, 1);
    assert!(installed("pacman"));
    pins.assert_unchanged();
}

fn pacman_config(args: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/pacman-conf")
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// `/etc/pacman.conf` with one more name on HoldPkg, readable by nobody.
fn config_holding(name: &str) -> &'static str {
    const COPY: &str = "/tmp/tidewise-rm-pacman.conf";
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let mut changed = 0;
    let copy: Vec<String> = conf
        .lines()
        .map(|line| {
            if line.starts_with("HoldPkg") {
                changed += 1;
                format!("{line} {name}")
            } else {
                line.to_string()
            }
        })
        .collect();
    assert_eq!(changed, 1, "one HoldPkg line in the image's pacman.conf");
    fs::write(COPY, copy.join("\n") + "\n").unwrap();
    COPY
}

/// A held package pulled in by `-s`: the dry run stops at pacman's question (default No, no list), and `--noconfirm`
/// takes the same default.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_04b_a_held_package_stops_the_dry_run_and_noconfirm_removes_nothing() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm4-held")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm4-top",
            depends: &["tidewise-dummy-rm4-held"],
            ..Dummy::default()
        }],
    );
    let conf = config_holding("tidewise-dummy-rm4-held");
    let list = package_list();

    // The held package comes in through -s, not by name.
    let print = pacman_as_nobody(&[
        "--config",
        conf,
        "-Rs",
        "--print",
        "--print-format",
        "%n %v",
        "--",
        "tidewise-dummy-rm4-top",
    ]);
    let real = run_pacman(&[
        "--config",
        conf,
        "-Rs",
        "--noconfirm",
        "--",
        "tidewise-dummy-rm4-top",
    ]);
    let after_real = package_list();

    let mut pins = Pins::default();
    pins.pin(
        "remove-holdpkg-print.stdout.txt",
        fixture!("remove-holdpkg-print.stdout.txt"),
        &print.stdout,
    );
    pins.pin(
        "remove-holdpkg-print.stderr.txt",
        fixture!("remove-holdpkg-print.stderr.txt"),
        &print.stderr,
    );
    pins.pin(
        "remove-holdpkg.stdout.txt",
        fixture!("remove-holdpkg.stdout.txt"),
        &real.stdout,
    );
    pins.pin(
        "remove-holdpkg.stderr.txt",
        fixture!("remove-holdpkg.stderr.txt"),
        &real.stderr,
    );
    assert_eq!((print.code, real.code), (1, 1));
    assert!(print.stdout.contains("HoldPkg was found in target list"));
    assert!(
        !print.stdout.contains("tidewise-dummy-rm4"),
        "no list at all"
    );
    assert!(
        real.stderr
            .contains("tidewise-dummy-rm4-held is designated as a HoldPkg")
    );
    assert_eq!(after_real, list, "nothing at all was removed");
    pins.assert_unchanged();
}

/// `HoldPkg` entries are shell patterns: `*`, `?` and `[...]` hold what they match. A pattern that matches nothing
/// is the control: the same dry run then prints the list.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_04c_holdpkg_entries_are_shell_patterns() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm4-held")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm4-top",
            depends: &["tidewise-dummy-rm4-held"],
            ..Dummy::default()
        }],
    );
    let dry_run_holding = |pattern: &str| {
        let conf = config_holding(pattern);
        pacman_as_nobody(&[
            "--config",
            conf,
            "-Rs",
            "--print",
            "--print-format",
            "%n %v",
            "--",
            "tidewise-dummy-rm4-top",
        ])
    };

    for pattern in [
        "tidewise-dummy-rm4-h?ld",
        "tidewise-dummy-rm4-he*",
        "tidewise-dummy-rm4-[gh]eld",
        "tidewise-dummy-rm4-[!x]eld",
    ] {
        let said = dry_run_holding(pattern);
        assert_eq!(said.code, 1, "{pattern}: {}", said.stdout);
        assert!(
            said.stdout.contains("HoldPkg was found in target list"),
            "{pattern}: {}",
            said.stdout
        );
    }
    let said = dry_run_holding("tidewise-dummy-rm4-[x]eld");
    assert_eq!(said.code, 0, "{}{}", said.stdout, said.stderr);
}

/// What `pacman-conf HoldPkg` says when pacman.conf has no HoldPkg line: the read side must tell that from a failure.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_04d_pacman_conf_without_a_holdpkg_line() {
    start();
    const COPY: &str = "/tmp/tidewise-rm-noholdpkg.conf";
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let copy: Vec<&str> = conf
        .lines()
        .filter(|line| !line.starts_with("HoldPkg"))
        .collect();
    fs::write(COPY, copy.join("\n") + "\n").unwrap();
    let output = std::process::Command::new("/usr/bin/pacman-conf")
        .args(["--config", COPY, "HoldPkg"])
        .env_clear()
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    println!(
        "exit {:?}\nstdout {:?}\nstderr {:?}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

// ---- 5: a group as a target -------------------------------------------------------------------------------

fn group_members(group: &'static [&'static str]) -> [Dummy<'static>; 2] {
    [
        Dummy {
            name: "tidewise-dummy-rm5-a",
            groups: group,
            ..Dummy::default()
        },
        Dummy {
            name: "tidewise-dummy-rm5-b",
            groups: group,
            ..Dummy::default()
        },
    ]
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_05_a_group_name_removes_every_member_without_asking_which() {
    start();
    install_dummies("--asexplicit", &group_members(&["tidewise-dummy-rm5-grp"]));

    let print = dry_run(&["tidewise-dummy-rm5-grp"]);
    // Without --noconfirm and with stdin at its end: what does pacman ask?
    let asked = run_pacman(&["-Rs", "--", "tidewise-dummy-rm5-grp"]);
    let kept_after_asking = installed("tidewise-dummy-rm5-a") && installed("tidewise-dummy-rm5-b");
    let real = remove("-Rs", &["tidewise-dummy-rm5-grp"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-group-print.stdout.txt",
        fixture!("remove-group-print.stdout.txt"),
        &print.stdout,
    );
    pins.pin(
        "remove-group-ask.stdout.txt",
        fixture!("remove-group-ask.stdout.txt"),
        &asked.stdout,
    );
    pins.pin(
        "remove-group-ask.stderr.txt",
        fixture!("remove-group-ask.stderr.txt"),
        &asked.stderr,
    );
    pins.pin(
        "remove-group.stdout.txt",
        fixture!("remove-group.stdout.txt"),
        &real.stdout,
    );
    assert_eq!((print.code, real.code), (0, 0));
    assert_eq!(
        (asked.code, kept_after_asking),
        (1, true),
        "end of input is not a yes"
    );
    assert!(!installed("tidewise-dummy-rm5-a") && !installed("tidewise-dummy-rm5-b"));
    pins.assert_unchanged();
}

/// A package with the same name as a group.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_05b_a_package_name_wins_over_a_group_of_the_same_name() {
    start();
    install_dummies("--asexplicit", &group_members(&["tidewise-dummy-rm5-same"]));
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm5-same")]);

    let ran = dry_run(&["tidewise-dummy-rm5-same"]);

    assert_eq!(
        (ran.code, ran.stdout.as_str()),
        (0, "tidewise-dummy-rm5-same 1.0-1\n")
    );
}

// ---- 6: configuration files -------------------------------------------------------------------------------

fn conf_package<'a>(
    name: &'a str,
    path: &'a [&'a str],
    file: &'a [(&'a str, &'a str)],
) -> Dummy<'a> {
    Dummy {
        name,
        backup: path,
        files: file,
        ..Dummy::default()
    }
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_06_rs_keeps_an_edited_config_as_pacsave_and_rns_does_not() {
    start();
    let cases = [
        (
            "tidewise-dummy-rm6-edited",
            "etc/tidewise-dummy-rm6-edited.conf",
            "-Rs",
            true,
        ),
        (
            "tidewise-dummy-rm6-plain",
            "etc/tidewise-dummy-rm6-plain.conf",
            "-Rs",
            false,
        ),
        (
            "tidewise-dummy-rm6-nosave",
            "etc/tidewise-dummy-rm6-nosave.conf",
            "-Rns",
            true,
        ),
    ];
    let mut pins = Pins::default();
    let mut left = Vec::new();
    let mut messages = Vec::new();
    for (name, path, flags, edit) in cases {
        let backup = [path];
        let files = [(path, "as shipped\n")];
        install_dummies("--asexplicit", &[conf_package(name, &backup, &files)]);
        let full = format!("/{path}");
        if edit {
            fs::write(&full, "edited by the user\n").unwrap();
        }
        let ran = remove(flags, &[name]);
        assert_eq!(ran.code, 0);
        let saved = fs::read_to_string(format!("{full}.pacsave")).ok();
        left.push((Path::new(&full).exists(), saved));
        messages.push(ran);
    }

    pins.pin(
        "remove-pacsave.stdout.txt",
        fixture!("remove-pacsave.stdout.txt"),
        &messages[0].stdout,
    );
    pins.pin(
        "remove-pacsave.stderr.txt",
        fixture!("remove-pacsave.stderr.txt"),
        &messages[0].stderr,
    );
    assert_eq!(left[0], (false, Some("edited by the user\n".to_string())));
    assert_eq!(left[1], (false, None), "an unedited file is simply removed");
    assert_eq!(left[2], (false, None), "-Rns loses the edit");
    pins.assert_unchanged();
}

// ---- 7: orphans -------------------------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_07_qdtq_leaves_out_an_optionally_required_package_and_qdttq_lists_it() {
    start();
    install_dummies(
        "--asdeps",
        &[
            pkg("tidewise-dummy-rm7-optional"),
            pkg("tidewise-dummy-rm7-orphan"),
        ],
    );
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm7-app",
            optdepends: &["tidewise-dummy-rm7-optional: for a test"],
            ..Dummy::default()
        }],
    );

    let one_t = pacman_as_nobody(&["-Qdtq"]);
    let two_t = pacman_as_nobody(&["-Qdttq"]);

    let mut pins = Pins::default();
    pins.pin(
        "orphans-qdtq.txt",
        fixture!("orphans-qdtq.txt"),
        &one_t.stdout,
    );
    pins.pin(
        "orphans-qdttq.txt",
        fixture!("orphans-qdttq.txt"),
        &two_t.stdout,
    );
    let has = |said: &Said, name: &str| said.stdout.lines().any(|line| line == name);
    assert!(has(&one_t, "tidewise-dummy-rm7-orphan") && has(&two_t, "tidewise-dummy-rm7-orphan"));
    assert!(!has(&one_t, "tidewise-dummy-rm7-optional"));
    assert!(has(&two_t, "tidewise-dummy-rm7-optional"));
    pins.assert_unchanged();
}

/// An orphan's own dependency is not listed as an orphan, and -s takes it along.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_07b_removing_the_listed_orphans_takes_more_than_was_listed() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm7b-under")]);
    install_dummies(
        "--asdeps",
        &[Dummy {
            name: "tidewise-dummy-rm7b-top",
            depends: &["tidewise-dummy-rm7b-under"],
            ..Dummy::default()
        }],
    );

    let listed = pacman_as_nobody(&["-Qdtq"]);
    let print = dry_run(&["tidewise-dummy-rm7b-top"]);

    assert!(
        listed
            .stdout
            .lines()
            .any(|line| line == "tidewise-dummy-rm7b-top")
    );
    assert!(
        !listed
            .stdout
            .lines()
            .any(|line| line == "tidewise-dummy-rm7b-under")
    );
    assert_eq!(
        print.stdout,
        "tidewise-dummy-rm7b-top 1.0-1\ntidewise-dummy-rm7b-under 1.0-1\n"
    );
}

// ---- 8: the real run against the dry run, and the tripwire ------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_08_the_real_run_removes_exactly_the_printed_list_and_the_tripwire_counts_it() {
    start();
    install_dummies(
        "--asdeps",
        &[pkg("tidewise-dummy-rm8-d1"), pkg("tidewise-dummy-rm8-d2")],
    );
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm8-app",
            depends: &["tidewise-dummy-rm8-d1", "tidewise-dummy-rm8-d2"],
            ..Dummy::default()
        }],
    );

    let print = dry_run(&["tidewise-dummy-rm8-app"]);
    let before = package_list();
    let real = remove("-Rs", &["tidewise-dummy-rm8-app"]);
    let after = package_list();

    let mut pins = Pins::default();
    pins.pin(
        "remove-print-three.stdout.txt",
        fixture!("remove-print-three.stdout.txt"),
        &print.stdout,
    );
    pins.pin(
        "remove-real.stdout.txt",
        fixture!("remove-real.stdout.txt"),
        &real.stdout,
    );
    pins.pin(
        "remove-real.stderr.txt",
        fixture!("remove-real.stderr.txt"),
        &real.stderr,
    );
    assert_eq!((print.code, real.code), (0, 0));
    let mut printed: Vec<&str> = print
        .stdout
        .lines()
        .map(|line| line.split_once(' ').unwrap().0)
        .collect();
    let mut gone = removed_names(&before, &after);
    printed.sort_unstable();
    gone.sort_unstable();
    assert_eq!(gone, printed);
    assert_eq!(gone.len(), 3);
    pins.assert_unchanged();
}

// ---- 9: two targets, one needing the other ----------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_09_two_targets_that_depend_on_each_other_go_in_one_transaction() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm9-a")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm9-b",
            depends: &["tidewise-dummy-rm9-a"],
            ..Dummy::default()
        }],
    );
    let targets = ["tidewise-dummy-rm9-a", "tidewise-dummy-rm9-b"];

    let needed_first = dry_run(&targets);
    let needing_first = dry_run(&[targets[1], targets[0]]);
    let real = remove("-Rs", &targets);

    let mut pins = Pins::default();
    pins.pin(
        "remove-two-print.stdout.txt",
        fixture!("remove-two-print.stdout.txt"),
        &needed_first.stdout,
    );
    pins.pin(
        "remove-two.stdout.txt",
        fixture!("remove-two.stdout.txt"),
        &real.stdout,
    );
    assert_eq!(
        (needed_first.code, needing_first.code, real.code),
        (0, 0, 0)
    );
    assert_eq!(
        needed_first.stdout, needing_first.stdout,
        "the order of the targets changes nothing"
    );
    assert!(!installed(targets[0]) && !installed(targets[1]));
    pins.assert_unchanged();
}

// ---- 10: two dependents -----------------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_10_every_dependent_gets_its_own_line() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm10-x")]);
    install_dummies(
        "--asexplicit",
        &[
            Dummy {
                name: "tidewise-dummy-rm10-y",
                depends: &["tidewise-dummy-rm10-x"],
                ..Dummy::default()
            },
            Dummy {
                name: "tidewise-dummy-rm10-z",
                depends: &["tidewise-dummy-rm10-x"],
                ..Dummy::default()
            },
        ],
    );

    let ran = dry_run(&["tidewise-dummy-rm10-x"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-needed-two.stdout.txt",
        fixture!("remove-needed-two.stdout.txt"),
        &ran.stdout,
    );
    pins.pin(
        "remove-needed-two.stderr.txt",
        fixture!("remove-needed-two.stderr.txt"),
        &ran.stderr,
    );
    assert_eq!(ran.code, 1);
    let said = format!("{}{}", ran.stdout, ran.stderr);
    for dependent in ["tidewise-dummy-rm10-y", "tidewise-dummy-rm10-z"] {
        assert!(
            said.contains(&format!("required by {dependent}")),
            "{dependent}: {said}"
        );
    }
    assert_eq!(said.matches("breaks dependency").count(), 2);
    assert_eq!(
        required_by("tidewise-dummy-rm10-x"),
        ["tidewise-dummy-rm10-y", "tidewise-dummy-rm10-z"]
    );
    pins.assert_unchanged();
}

// ---- 11: a target that is not installed -------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_11_a_target_that_is_not_installed_is_told_apart_from_a_needed_one() {
    start();
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm11-here")]);

    let missing = dry_run(&["tidewise-dummy-rm11-nosuch"]);
    let mixed = dry_run(&["tidewise-dummy-rm11-here", "tidewise-dummy-rm11-nosuch"]);

    let mut pins = Pins::default();
    pins.pin(
        "remove-not-installed.stdout.txt",
        fixture!("remove-not-installed.stdout.txt"),
        &missing.stdout,
    );
    pins.pin(
        "remove-not-installed.stderr.txt",
        fixture!("remove-not-installed.stderr.txt"),
        &missing.stderr,
    );
    pins.pin(
        "remove-not-installed-mixed.stdout.txt",
        fixture!("remove-not-installed-mixed.stdout.txt"),
        &mixed.stdout,
    );
    pins.pin(
        "remove-not-installed-mixed.stderr.txt",
        fixture!("remove-not-installed-mixed.stderr.txt"),
        &mixed.stderr,
    );
    assert_eq!((missing.code, mixed.code), (1, 1));
    assert!(
        missing
            .stderr
            .contains("target not found: tidewise-dummy-rm11-nosuch")
    );
    assert!(
        mixed
            .stderr
            .contains("target not found: tidewise-dummy-rm11-nosuch")
    );
    assert!(
        !mixed.stdout.contains("tidewise-dummy-rm11-here"),
        "no partial list"
    );
    pins.assert_unchanged();
}

// ---- 12: the installed groups -----------------------------------------------------------------------------

/// `pacman -Qg` is how the read side tells a group name from a name that is just not installed. What it says with no
/// group installed at all, and with one.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_12_qg_lists_group_and_member_and_says_nothing_without_groups() {
    start();
    let none = pacman_as_nobody(&["-Qg"]);
    println!(
        "no groups: exit {} stdout {:?} stderr {:?}",
        none.code, none.stdout, none.stderr
    );
    install_dummies(
        "--asexplicit",
        &group_members(&["tidewise-dummy-rm12-group"]),
    );
    let some = pacman_as_nobody(&["-Qg"]);
    println!(
        "with a group: exit {} stdout {:?} stderr {:?}",
        some.code, some.stdout, some.stderr
    );
    assert_eq!(some.code, 0);
    assert!(
        some.stdout.lines().all(|line| line.split(' ').count() == 2),
        "{}",
        some.stdout
    );
}

// ---- 13: no orphans ---------------------------------------------------------------------------------------

/// What `pacman -Qdtq` says when there is nothing to list: the read side must tell that from a failure. The image has
/// no orphans of its own, and `start` removes the measurement packages.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn rm_measure_13_qdtq_with_no_orphans_exits_1_and_says_nothing() {
    start();
    let none = pacman_as_nobody(&["-Qdtq"]);
    println!(
        "exit {} stdout {:?} stderr {:?}",
        none.code, none.stdout, none.stderr
    );
    assert_eq!(
        (none.code, none.stdout.as_str(), none.stderr.as_str()),
        (1, "", "")
    );
}
