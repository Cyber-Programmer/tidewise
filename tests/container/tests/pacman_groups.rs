//! Reading every package group (WBS 6.12) against the real pacman: `tidewise_pacman::package_groups` and
//! `installed_names`, and the saved `-Sg` output the unit tests read.
//!
//! No `reset_world` here: it takes core and extra out of pacman.conf, and the groups this reads are theirs.
//! (A file of its own, because one container runs one file.) The groups with a package in two repositories are
//! in `pacman_groups_two_repos.rs`.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh`).

use tidewise_pacman::{installed_names, package_groups};

mod common;
use common::*;

const NAMES: &str = include_str!("../../fixtures/pacman/sg-names.txt");

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn the_group_names_fixture_is_what_pacman_prints_now() {
    assert_inside_the_test_container();
    assert_eq!(pacman_stdout(&["-Sg"]), NAMES);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn every_group_is_read_with_all_its_members_in_pacmans_order() {
    assert_inside_the_test_container();
    let groups = package_groups().unwrap();

    let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
    assert_eq!(names, NAMES.lines().collect::<Vec<_>>());
    assert!(groups.iter().all(|group| !group.members.is_empty()));

    // The same figures as the measurement of 9 Dec (the image's archive snapshot is frozen).
    let total: usize = groups.iter().map(|group| group.members.len()).sum();
    assert_eq!(total, 2437);
    let by_name = |name: &str| groups.iter().find(|group| group.name == name).unwrap();
    assert_eq!(by_name("pro-audio").members.len(), 284);

    // What the single-group call prints is the same list, which is what the choose-members card reads.
    let plasma = by_name("plasma");
    let printed: Vec<String> = pacman_stdout(&["-Sg", "plasma"])
        .lines()
        .map(|line| line.trim_start_matches("plasma ").to_string())
        .collect();
    assert_eq!(plasma.members, printed);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn the_installed_names_are_what_pacman_qq_prints() {
    assert_inside_the_test_container();
    let read = installed_names().unwrap();
    let printed: Vec<String> = pacman_stdout(&["-Qq"])
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(read, printed);
    assert!(read.iter().any(|name| name == "pacman"));
}
