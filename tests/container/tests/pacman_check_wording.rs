//! Pins the exact words of pacman's provider question as the helper reads them (WBS 6.20a, decision 0011). The helper
//! accepts only known lines, so a new wording would stop installs. This test fails when the pacman of the test image
//! changes: capture the files again, read the difference, then change `crates/pacman/src/check.rs` if needed.
//!
//! The image holds a frozen package snapshot, so this notices a new pacman only when the image is refreshed.
//!
//! Real pacman, as root: only inside the test container (`tests/container/run.sh`).

use std::fs;
use std::os::unix::fs::symlink;
use std::process::{Command, Stdio};

mod common;
use common::*;

const VERSION: &str = include_str!("../../fixtures/pacman-check/pacman-version.txt");
const STDOUT: &str = include_str!("../../fixtures/pacman-check/pinned-question.out");
const STDERR: &str = include_str!("../../fixtures/pacman-check/pinned-question.err");

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn pacman_still_words_a_provider_question_as_the_helper_reads_it() {
    assert_inside_the_test_container();
    reset_world();
    assert_eq!(
        pacman_stdout(&["-Q", "--", "pacman"]),
        VERSION,
        "the image has another pacman: capture the pinned output again and read the difference"
    );

    // The helper's folder, command line and environment.
    let lists = "/run/tidewise-helper-lists";
    fs::create_dir_all(format!("{lists}/sync")).unwrap();
    fs::create_dir_all(format!("{lists}/check-cache-1-0")).unwrap();
    symlink("/var/lib/pacman/local", format!("{lists}/local")).unwrap();
    fs::copy(
        format!("{REAL_SYNC}/{REPO}.db"),
        format!("{lists}/sync/{REPO}.db"),
    )
    .unwrap();
    let output = Command::new("/usr/bin/pacman")
        .args([
            "-Sw",
            "--dbpath",
            "/run/tidewise-helper-lists/",
            "--cachedir",
            "/run/tidewise-helper-lists/check-cache-1-0/",
            "--logfile",
            "/dev/null",
            "--",
            &format!("{REPO}/tidewise-dummy-needs-virtual"),
        ])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert_eq!(stdout, STDOUT);
    assert_eq!(stderr, STDERR);
    let check = tidewise_pacman::parse_check(&stdout, &stderr).unwrap();
    assert_eq!(check.questions.len(), 1);
    assert_eq!(check.questions[0].dependency, "tidewise-virtual");
    // Nothing was downloaded.
    assert_eq!(
        fs::read_dir(format!("{lists}/check-cache-1-0"))
            .unwrap()
            .count(),
        0
    );
}
