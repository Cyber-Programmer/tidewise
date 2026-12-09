//! A package group whose package is in two repositories (WBS 6.12), against the real pacman.
//!
//! This is every user with a testing repository enabled: the same group is in `extra` and `extra-testing`.
//! Measured on 9 Dec (pacman 7.1.0): `pacman -Sg <group>` prints the same `group member` line twice and exits 0,
//! while `pacman -Sg` with no argument lists the group once. `parse_sg` used to call that a parse error, which broke
//! the choose-members card for such a group. The package is `tidewise-dummy-upd-grp` (`groups=('tidewise-grp')`),
//! put in the test repository and in a second one with the helpers of `common`.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh`).

use tidewise_pacman::{PackageGroup, package_groups};

mod common;
use common::*;

const TWO_REPOS: &str = include_str!("../../fixtures/pacman/sg-two-repos.txt");
const FILE: &str = "tidewise-dummy-upd-grp-2.0-1-any.pkg.tar.zst";

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_group_in_two_repositories_prints_its_member_twice_and_is_read_once() {
    assert_inside_the_test_container();
    reset_world();
    add_newer(FILE);
    first_repository_without_upgrade(FILE);

    // The fact, saved as a fixture: the same line twice.
    assert_eq!(pacman_stdout(&["-Sg", "tidewise-grp"]), TWO_REPOS);
    // The list of names has the group once.
    assert_eq!(pacman_stdout(&["-Sg"]), "tidewise-grp\n");

    assert_eq!(
        package_groups().unwrap(),
        vec![PackageGroup {
            name: "tidewise-grp".to_string(),
            members: vec!["tidewise-dummy-upd-grp".to_string()],
        }]
    );
}
