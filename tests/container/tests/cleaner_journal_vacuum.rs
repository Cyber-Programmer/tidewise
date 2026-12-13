//! What `journalctl --vacuum-time` removes (WBS 8.4, reading R4b): a measurement behind decision 0022. The journal
//! files are made here, by `systemd-journal-remote`, with entry times chosen by the test, and then given the name
//! journald gives an archived file. Nothing of any real journal is used.
//!
//! Inside the Tidewise test container only (`tests/container/run.sh cleaner`).

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

mod common;
use common::*;

const FOLDER: &str = "/tmp/journal-vacuum";
const SEQUENCE_ID: &str = "11111111111111111111111111111111";
const DAY: u64 = 24 * 60 * 60 * 1_000_000;

fn now() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros(),
    )
    .unwrap()
}

/// A journal file with one entry at each of `times` (microseconds since 1970), in that order.
fn make_journal(path: &str, times: &[u64]) {
    let mut remote = Command::new("/usr/lib/systemd/systemd-journal-remote")
        .args(["--split-mode=none", &format!("--output={path}"), "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut entries = String::new();
    for (index, time) in times.iter().enumerate() {
        entries.push_str(&format!(
            "__REALTIME_TIMESTAMP={time}\n__MONOTONIC_TIMESTAMP={}\n\
             _BOOT_ID=22222222222222222222222222222222\n_MACHINE_ID=33333333333333333333333333333333\n\
             MESSAGE=made by a Tidewise test {index}\n\n",
            index + 1
        ));
    }
    remote
        .stdin
        .take()
        .unwrap()
        .write_all(entries.as_bytes())
        .unwrap();
    assert!(remote.wait().unwrap().success());
}

/// The name journald gives an archived file: the sequence id, the first entry's number and its time, in hexadecimal.
fn archived_name(first_number: u64, first_time: u64) -> String {
    format!("system@{SEQUENCE_ID}-{first_number:016x}-{first_time:016x}.journal")
}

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
