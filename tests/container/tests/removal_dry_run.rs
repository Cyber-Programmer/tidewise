//! `tidewise_pacman::removal_dry_run` (WBS 7.2) against the real pacman: the app's own code, not a copy of its
//! commands. Root sets the packages up; the test binary starts itself again as `nobody` (child mode, as in
//! `resolver.rs`) and the child reads the machine and does the dry run.
//!
//! Real pacman, inside the Tidewise test container only (`tests/container/run.sh`).

use std::fs;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use tidewise_pacman::{RemovalCheck, RemovalError, orphans, removal_dry_run};

mod common;
use common::*;

const NOBODY: u32 = 65534;
const CONF: &str = "/etc/pacman.conf";

fn summary(check: &Result<RemovalCheck, RemovalError>) -> String {
    match check {
        Err(error) => format!("error: {error}"),
        Ok(RemovalCheck::Listed(plan)) => {
            let items: Vec<String> = plan
                .items
                .iter()
                .map(|item| {
                    format!(
                        "{}@{}:{}:[{}]",
                        item.name,
                        item.version,
                        if item.picked { "picked" } else { "pulled" },
                        item.optional_for.join(",")
                    )
                })
                .collect();
            format!("listed {}", items.join(" "))
        }
        Ok(RemovalCheck::NotInstalled(names)) => format!("not-installed {}", names.join(" ")),
        Ok(RemovalCheck::GroupName(names)) => format!("group {}", names.join(" ")),
        Ok(RemovalCheck::Protected(found)) => {
            let found: Vec<String> = found
                .iter()
                .map(|p| format!("{}={:?}", p.name, p.family))
                .collect();
            format!("protected {}", found.join(" "))
        }
        Ok(RemovalCheck::Needed(needs)) => {
            let needs: Vec<String> = needs
                .iter()
                .map(|n| format!("{}<-{}", n.target, n.required_by))
                .collect();
            format!("needed {}", needs.join(" "))
        }
        Ok(RemovalCheck::Held) => "held".to_string(),
    }
}

/// Not a test of its own: the parent starts it as `nobody` with `REMOVAL_TARGETS=a,b`. Without that it passes and
/// does nothing.
#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn removal_child() {
    let Ok(targets) = std::env::var("REMOVAL_TARGETS") else {
        return;
    };
    let targets: Vec<String> = targets.split(',').map(str::to_string).collect();
    let uid = fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().next().map(str::to_string))
        .unwrap_or_default();
    println!("CHECKED uid={uid} {}", summary(&removal_dry_run(&targets)));
}

/// Not a test of its own either, with `REMOVAL_ORPHANS=1`: what the app does, with every orphan that can be ticked
/// ticked.
#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn orphans_child() {
    if std::env::var_os("REMOVAL_ORPHANS").is_none() {
        return;
    }
    let found = match orphans() {
        Ok(found) => found,
        Err(error) => return println!("ORPHANS error: {error}"),
    };
    let listed: Vec<String> = found
        .iter()
        .map(|orphan| match orphan.protected {
            Some(family) => format!("{}={family:?}", orphan.name),
            None => orphan.name.clone(),
        })
        .collect();
    let ticked: Vec<String> = found
        .into_iter()
        .filter(|orphan| orphan.protected.is_none())
        .map(|orphan| orphan.name)
        .collect();
    let confirm = if ticked.is_empty() {
        "none".to_string()
    } else {
        summary(&removal_dry_run(&ticked))
    };
    println!("ORPHANS [{}] CONFIRM {confirm}", listed.join(" "));
}

/// The orphans as `nobody` sees them.
fn orphans_as_nobody() -> String {
    let output = as_nobody("orphans_child", "REMOVAL_ORPHANS", "1");
    output
        .lines()
        .find_map(|line| line.find("ORPHANS ").map(|at| line[at..].to_string()))
        .unwrap_or_else(|| panic!("the child printed no result: {output}"))
}

/// Runs one child test of this binary as `nobody` and returns what it printed.
fn as_nobody(test: &str, key: &str, value: &str) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", test, "--nocapture"])
        .args(["--test-threads=1"])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env(key, value)
        .uid(NOBODY)
        .gid(NOBODY)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The dry run as `nobody`: its summary line.
fn checked(targets: &[&str]) -> String {
    let stdout = as_nobody("removal_child", "REMOVAL_TARGETS", &targets.join(","));
    let line = stdout
        .lines()
        .find_map(|line| line.split_once("CHECKED uid=").map(|(_, rest)| rest))
        .unwrap_or_else(|| panic!("the child printed no result: {stdout}"));
    let (uid, rest) = line.split_once(' ').unwrap();
    assert_eq!(uid, NOBODY.to_string(), "the dry run must not run as root");
    rest.to_string()
}

fn start() {
    assert_inside_the_test_container();
    remove_measurement_packages();
}

fn pkg(name: &str) -> Dummy<'_> {
    Dummy {
        name,
        ..Dummy::default()
    }
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn the_list_the_optional_warning_and_the_refusals_on_real_pacman() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm20-dep")]);
    install_dummies(
        "--asexplicit",
        &[
            Dummy {
                name: "tidewise-dummy-rm20-top",
                depends: &["tidewise-dummy-rm20-dep"],
                groups: &["tidewise-dummy-rm20-group"],
                ..Dummy::default()
            },
            Dummy {
                name: "tidewise-dummy-rm20-other",
                optdepends: &["tidewise-dummy-rm20-dep: for a test"],
                ..Dummy::default()
            },
        ],
    );
    let before = package_list();

    assert_eq!(
        checked(&["tidewise-dummy-rm20-top"]),
        "listed tidewise-dummy-rm20-top@1.0-1:picked:[] \
         tidewise-dummy-rm20-dep@1.0-1:pulled:[tidewise-dummy-rm20-other]"
    );
    assert_eq!(
        checked(&["tidewise-dummy-rm20-dep"]),
        "needed tidewise-dummy-rm20-dep<-tidewise-dummy-rm20-top"
    );
    assert_eq!(
        checked(&["tidewise-dummy-rm20-nosuch"]),
        "not-installed tidewise-dummy-rm20-nosuch"
    );
    assert_eq!(
        checked(&["tidewise-dummy-rm20-group"]),
        "group tidewise-dummy-rm20-group"
    );
    assert_eq!(checked(&["pacman"]), "protected pacman=Core");
    assert_eq!(package_list(), before, "a dry run changes nothing");
}

/// Review 7.4 R-03: a name that is an installed package and an installed group is refused on the read side too.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_package_named_like_an_installed_group_gets_no_list() {
    start();
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm23-member",
            groups: &["tidewise-dummy-rm23"],
            ..Dummy::default()
        }],
    );
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm23")]);
    let before = package_list();

    assert_eq!(
        checked(&["tidewise-dummy-rm23"]),
        "group tidewise-dummy-rm23"
    );
    assert_eq!(package_list(), before, "a dry run changes nothing");
}

/// The packaged pacman.conf with one more HoldPkg name; put back when dropped.
struct Holding(String);

impl Holding {
    fn also(name: &str) -> Holding {
        let original = fs::read_to_string(CONF).unwrap();
        let changed = original.replacen("HoldPkg", &format!("HoldPkg = {name}\nHoldPkg"), 1);
        assert_ne!(
            changed, original,
            "a HoldPkg line in the image's pacman.conf"
        );
        fs::write(CONF, changed).unwrap();
        Holding(original)
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        fs::write(CONF, &self.0).unwrap();
    }
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_holdpkg_pattern_refuses_the_target_and_stops_pacman_when_s_pulls_it_in() {
    start();
    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm21-held")]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm21-top",
            depends: &["tidewise-dummy-rm21-held"],
            ..Dummy::default()
        }],
    );
    let _holding = Holding::also("tidewise-dummy-rm21-h?ld");

    assert_eq!(
        checked(&["tidewise-dummy-rm21-held"]),
        "protected tidewise-dummy-rm21-held=Held"
    );
    // Only pacman's own dry run sees that `-s` pulls it in: it stops at its question.
    assert_eq!(checked(&["tidewise-dummy-rm21-top"]), "held");
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_kernel_that_s_pulls_in_is_found_by_its_pkgbase_file_and_refused() {
    start();
    install_dummies(
        "--asdeps",
        &[Dummy {
            name: "tidewise-dummy-rm22-kern",
            files: &[(
                "usr/lib/modules/0.0.0-tidewise22/pkgbase",
                "tidewise-dummy-rm22-kern\n",
            )],
            ..Dummy::default()
        }],
    );
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm22-top",
            depends: &["tidewise-dummy-rm22-kern"],
            ..Dummy::default()
        }],
    );
    assert_eq!(
        checked(&["tidewise-dummy-rm22-top"]),
        "protected tidewise-dummy-rm22-kern=Kernel"
    );
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn real_orphans_a_protected_one_is_marked_and_the_others_still_get_their_list() {
    start();
    assert_eq!(orphans_as_nobody(), "ORPHANS [] CONFIRM none");

    install_dummies("--asdeps", &[pkg("tidewise-dummy-rm23-dep")]);
    install_dummies(
        "--asdeps",
        &[Dummy {
            name: "tidewise-dummy-rm23-orphan",
            depends: &["tidewise-dummy-rm23-dep"],
            ..Dummy::default()
        }],
    );
    // A second orphan that is protected: an old kernel nothing needs any more.
    install_dummies(
        "--asdeps",
        &[Dummy {
            name: "tidewise-dummy-rm23-kern",
            files: &[(
                "usr/lib/modules/0.0.0-tidewise23/pkgbase",
                "tidewise-dummy-rm23-kern\n",
            )],
            ..Dummy::default()
        }],
    );
    let before = package_list();
    assert_eq!(
        orphans_as_nobody(),
        "ORPHANS [tidewise-dummy-rm23-kern=Kernel tidewise-dummy-rm23-orphan] CONFIRM listed \
         tidewise-dummy-rm23-orphan@1.0-1:picked:[] tidewise-dummy-rm23-dep@1.0-1:pulled:[]"
    );
    assert_eq!(package_list(), before, "a dry run changes nothing");
}
