//! What `journalctl --vacuum-time` removes (WBS 8.4, reading R4b): a measurement behind decision 0022. The journal
//! files are made here, by `systemd-journal-remote`, with entry times chosen by the test, and then given the name
//! journald gives an archived file. Nothing of any real journal is used.
//!
//! Inside the Tidewise test container only (`tests/container/run.sh cleaner`).

use std::fs;
use std::path::Path;
use std::process::Command;

mod common;
mod journal_files;
use common::*;
use journal_files::*;

const FOLDER: &str = "/tmp/journal-vacuum";

struct Made {
    /// First entry 40 days ago, last 30 days ago.
    old: String,
    /// First entry 20 days ago, last one day ago.
    spanning: String,
}

/// Two archived files and one active one. The active one holds only old entries.
fn make_folder() -> Made {
    let _ = fs::remove_dir_all(FOLDER);
    fs::create_dir_all(FOLDER).unwrap();
    let now = now();
    let old = archived_name(1, now - 40 * DAY);
    let spanning = archived_name(100, now - 20 * DAY);
    make_journal(
        &format!("{FOLDER}/{old}"),
        &[now - 40 * DAY, now - 30 * DAY],
    );
    make_journal(
        &format!("{FOLDER}/{spanning}"),
        &[now - 20 * DAY, now - DAY],
    );
    make_journal(&format!("{FOLDER}/system.journal"), &[now - 50 * DAY]);
    Made { old, spanning }
}

fn listing() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(FOLDER)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn journalctl(args: &[&str]) -> String {
    let ran = Command::new("/usr/bin/journalctl")
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(ran.status.success(), "journalctl {args:?}");
    format!(
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    )
}

fn there(name: &str) -> bool {
    Path::new(FOLDER).join(name).exists()
}

#[test]
#[ignore = "removes journal files: only inside the test container (tests/container/run.sh)"]
fn cleaner_vacuum_time_judges_a_file_by_its_first_entry() {
    assert_inside_the_test_container();
    let made = make_folder();
    let header = journalctl(&[&format!("--file={FOLDER}/{}", made.spanning), "--header"]);
    let before = listing();

    let ran = journalctl(&[&format!("--directory={FOLDER}"), "--vacuum-time=10days"]);

    println!("=== FIXTURE journal-header.txt");
    println!("{header}");
    println!("=== END FIXTURE");
    println!("=== FIXTURE journal-vacuum.txt");
    println!("--- before {before:#?}");
    println!("--- journalctl --vacuum-time=10days\n{ran}");
    println!("--- after {:#?}", listing());
    println!("=== END FIXTURE");

    assert!(!there(&made.old));
    // Its last entry is one day old, far newer than the cutoff, and it is gone all the same.
    assert!(!there(&made.spanning));
    assert!(there("system.journal"), "the active file is never removed");
}

/// The first entry's time, from an archived file's name.
fn first_time(name: &str) -> u64 {
    let hex = name
        .trim_end_matches(".journal")
        .rsplit('-')
        .next()
        .unwrap();
    u64::from_str_radix(hex, 16).unwrap()
}

/// The way to remove only files whose every entry is older than the cutoff: aim journalctl's limit halfway between
/// the first entry of the newest file to remove and the first entry of the oldest file to keep. journalctl works the
/// limit out when it runs, a moment after the age was computed, so an age aimed exactly at the file to keep would
/// remove that file too.
#[test]
#[ignore = "removes journal files: only inside the test container (tests/container/run.sh)"]
fn cleaner_vacuum_up_to_the_oldest_file_that_must_stay_keeps_every_newer_entry() {
    assert_inside_the_test_container();
    let made = make_folder();
    let limit = first_time(&made.old).midpoint(first_time(&made.spanning));
    let age = (now() - limit) / 1_000_000;

    let ran = journalctl(&[
        &format!("--directory={FOLDER}"),
        &format!("--vacuum-time={age}s"),
    ]);

    println!("--- journalctl --vacuum-time={age}s\n{ran}");
    assert!(!there(&made.old));
    assert!(there(&made.spanning));
    assert!(there("system.journal"));
}
