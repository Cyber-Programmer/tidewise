//! How each family of golden rule 8 could be detected (WBS 7.1, research half; decision 0021), measured with the real
//! pacman. Test names start with `protected_measure_`.
//!
//! The image has no kernel, bootloader, desktop, audio or network packages, so a dummy kernel stands in; what the real
//! ones are called is not measured here.
//!
//! Real pacman, inside the Tidewise test container only (`tests/container/run.sh`).

use std::fs;

mod common;
use common::*;

const PKGBASE_FILE: &str = "usr/lib/modules/0.0.0-tidewise/pkgbase";

/// A kernel whose name does not contain "linux".
fn kernel() -> Dummy<'static> {
    Dummy {
        name: "tidewise-dummy-rm-kernel",
        files: &[(PKGBASE_FILE, "tidewise-dummy-rm-kernel\n")],
        ..Dummy::default()
    }
}

fn start() {
    assert_inside_the_test_container();
    remove_measurement_packages();
}

fn owner(path: &str) -> Said {
    pacman_as_nobody(&["-Qoq", "--", path])
}

macro_rules! fixture {
    ($file:literal) => {
        include_str!(concat!("../../fixtures/pacman/container/", $file))
    };
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn protected_measure_the_journal_boot_and_networkd_are_parts_of_systemd() {
    start();
    for path in [
        "/usr/lib/systemd/systemd-journald",
        "/usr/bin/bootctl",
        "/usr/lib/systemd/systemd-networkd",
    ] {
        let said = owner(path);
        assert_eq!(
            (said.code, said.stdout.as_str()),
            (0, "systemd\n"),
            "{path}"
        );
    }
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn protected_measure_what_base_depends_on() {
    start();
    let info = pacman_stdout(&["-Qi", "base"]);
    let depends = info
        .lines()
        .find(|line| line.starts_with("Depends On"))
        .unwrap();
    let mut pins = Pins::default();
    pins.pin(
        "protected-base-depends.txt",
        fixture!("protected-base-depends.txt"),
        &format!("{depends}\n"),
    );
    pins.assert_unchanged();
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn protected_measure_a_kernel_is_found_by_its_pkgbase_file_not_by_its_name() {
    start();
    install_dummies("--asexplicit", &[kernel()]);

    let owned = owner(&format!("/{PKGBASE_FILE}"));
    let by_name: Vec<String> = pacman_stdout(&["-Qq"])
        .lines()
        .filter(|name| name.starts_with("linux"))
        .map(str::to_string)
        .collect();
    // A pkgbase file no package owns (a leftover).
    fs::create_dir_all("/usr/lib/modules/0.0.0-leftover").unwrap();
    fs::write("/usr/lib/modules/0.0.0-leftover/pkgbase", "gone\n").unwrap();
    let unowned = owner("/usr/lib/modules/0.0.0-leftover/pkgbase");
    fs::remove_dir_all("/usr/lib/modules/0.0.0-leftover").unwrap();

    let mut pins = Pins::default();
    pins.pin(
        "protected-names-starting-linux.txt",
        fixture!("protected-names-starting-linux.txt"),
        &format!("{}\n", by_name.join("\n")),
    );
    pins.pin(
        "protected-unowned-pkgbase.stderr.txt",
        fixture!("protected-unowned-pkgbase.stderr.txt"),
        &unowned.stderr,
    );
    assert_eq!(
        (owned.code, owned.stdout.as_str()),
        (0, "tidewise-dummy-rm-kernel\n")
    );
    assert!(
        !by_name
            .iter()
            .any(|name| name == "tidewise-dummy-rm-kernel")
    );
    assert!(
        by_name.iter().any(|name| name == "linux-api-headers"),
        "not a kernel"
    );
    assert_eq!((unowned.code, unowned.stdout.as_str()), (1, ""));
    pins.assert_unchanged();
}

/// Without -d pacman refuses to remove what a protected package needs, so only the top-level package needs listing.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn protected_measure_pacman_itself_guards_a_protected_packages_dependencies() {
    start();
    install_dummies(
        "--asdeps",
        &[Dummy {
            name: "tidewise-dummy-rm-under",
            ..Dummy::default()
        }],
    );
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm-guarded",
            depends: &["tidewise-dummy-rm-under"],
            ..Dummy::default()
        }],
    );

    let said = pacman_as_nobody(&["-Rs", "--print", "--", "tidewise-dummy-rm-under"]);

    assert_eq!(said.code, 1);
    let all = format!("{}{}", said.stdout, said.stderr);
    assert!(
        all.contains("required by tidewise-dummy-rm-guarded"),
        "{all}"
    );
}

/// -s can pull a protected package into the list, so the check must look at the whole list.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn protected_measure_s_can_pull_a_kernel_into_the_list() {
    start();
    install_dummies("--asdeps", &[kernel()]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm-innocent",
            depends: &["tidewise-dummy-rm-kernel"],
            ..Dummy::default()
        }],
    );

    let said = pacman_as_nobody(&[
        "-Rs",
        "--print",
        "--print-format",
        "%n %v",
        "--",
        "tidewise-dummy-rm-innocent",
    ]);

    let mut pins = Pins::default();
    pins.pin(
        "protected-pulled-in.stdout.txt",
        fixture!("protected-pulled-in.stdout.txt"),
        &said.stdout,
    );
    assert_eq!(said.code, 0);
    assert!(
        said.stdout
            .lines()
            .any(|line| line == "tidewise-dummy-rm-kernel 1.0-1")
    );
    pins.assert_unchanged();
}
