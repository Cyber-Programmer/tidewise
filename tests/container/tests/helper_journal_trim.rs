//! The helper's journal trim, end to end (WBS 8.6, decision 0022 option B, threat T-31): the real `tidewise-helper` as
//! real root, on journal files made with `systemd-journal-remote`, inside the Tidewise test container. A trim that
//! removes exactly the confirmed files, and every way it refuses.
//!
//! The machine id is one the test writes, so the folders are the test's own. Nothing of any real journal is used.
//!
//! One thing cannot be tried here: a file swapped **between** the helper's plan and its removal. That window is opened
//! in the helper's unit tests (`journal_trim.rs`), through its seam.
//!
//! Root, and it changes `/var/log/journal`: only inside the test container (`tests/container/run.sh`).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::Path;
use std::process::Command;

mod common;
mod journal_files;
use common::*;
use journal_files::{DAY, archived_name, make_journal, now};

const MACHINE: &str = "0123456789abcdef0123456789abcdef";
const OTHER_MACHINE: &str = "fedcba9876543210fedcba9876543210";
const VAR: &str = "/var/log/journal";
const RUN: &str = "/run/log/journal";
const ELSEWHERE: &str = "/tmp/journal-trim-elsewhere";
const OK_LINE: &str = "{\"finished\":\"ok\"}";
const DAMAGED: &str = "system@000660c361ae522b-0123456789abcdef.journal~";

fn var() -> String {
    format!("{VAR}/{MACHINE}")
}

fn run_folder() -> String {
    format!("{RUN}/{MACHINE}")
}

fn folder(path: &str) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn there(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn remove_whatever(path: &str) {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).unwrap(),
        Ok(_) => fs::remove_file(path).unwrap(),
        Err(_) => {}
    }
}

/// Both journal roots anew, each with an empty folder of the test's machine.
fn start() {
    assert_inside_the_test_container();
    fs::write("/etc/machine-id", format!("{MACHINE}\n")).unwrap();
    for path in [VAR, RUN, ELSEWHERE] {
        remove_whatever(path);
    }
    folder(VAR);
    folder(RUN);
    folder(&var());
    folder(&run_folder());
    folder(ELSEWHERE);
}

/// An archived file of `folder` whose entries are `days` old. Returns its name.
fn archived(folder: &str, number: u64, days: u64) -> String {
    let time = now() - days * DAY;
    let name = archived_name(number, time);
    make_journal(&format!("{folder}/{name}"), &[time, time + 1]);
    name
}

/// The same, as a user's file.
fn user_archived(folder: &str, number: u64, days: u64) -> String {
    let name = archived(folder, number, days);
    let user = name.replacen("system@", "user-1000@", 1);
    fs::rename(format!("{folder}/{name}"), format!("{folder}/{user}")).unwrap();
    user
}

fn space(paths: &[String]) -> u64 {
    paths
        .iter()
        .map(|path| fs::metadata(path).unwrap().blocks() * 512)
        .sum()
}

/// Every file of a folder with its bytes. A folder that is not there holds none.
fn contents(folder: &str) -> BTreeMap<String, Vec<u8>> {
    if !there(folder) {
        return BTreeMap::new();
    }
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (
                path.display().to_string(),
                fs::read(&path).unwrap_or_default(),
            )
        })
        .collect()
}

/// (the JSON of a trim request, the summary the helper must be given in argv).
fn trim_request(age: &str, names: &[&str]) -> (String, String) {
    let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    let json = format!(
        r#"{{"protocol_version":4,"action":{{"trim_journal":{{"age":"{age}","files":[{}]}}}}}}"#,
        quoted.join(",")
    );
    let words = match age {
        "one_week" => "1 week",
        "two_weeks" => "2 weeks",
        _ => "1 month",
    };
    let plural = if names.len() == 1 { "" } else { "s" };
    let summary = format!(
        "trim journal of {} file{plural} older than {words}",
        names.len()
    );
    (json, summary)
}

fn stopped(reason: &str) -> String {
    format!(r#"{{"helper_stopped":"{reason}"}}"#)
}

fn removed_line(names: &[&str]) -> String {
    let mut names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    names.sort();
    format!(r#"{{"removed_files":{{"names":[{}]}}}}"#, names.join(","))
}

fn freed_line(files: u32, bytes: u64) -> String {
    format!(r#"{{"freed":{{"files":{files},"bytes":{bytes},"linked_files":0}}}}"#)
}

/// The helper's run of a request it must refuse: the error it ends with, and nothing changed anywhere.
fn refused(request: &(String, String), error: &str) {
    let journal = FakeJournal::start();
    let before = (snapshot(), contents(&run_folder()));
    let ran = run(&request.1, request.0.as_bytes());
    assert_eq!(ran.status.code(), Some(1), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines(),
        [format!("{{\"finished\":{{\"error\":{error}}}}}")],
        "{}",
        ran.stderr
    );
    assert_eq!(differences(&before.0, &snapshot()), Vec::<String>::new());
    assert_eq!(before.1, contents(&run_folder()));
    for entry in journal.datagrams() {
        assert!(!entry.contains(".journal"), "{entry}");
    }
}

// ---- the trim that goes through ----------------------------------------------------------------------------

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_trim_removes_exactly_the_confirmed_files_and_nothing_else() {
    start();
    let (var, run_at) = (var(), run_folder());
    let old = archived(&var, 1, 30);
    let user = user_archived(&var, 2, 20);
    let in_memory = archived(&run_at, 3, 10);
    let recent = archived(&var, 4, 1);
    let active = format!("{var}/system.journal");
    make_journal(&active, &[now() - 60 * DAY]);
    fs::write(format!("{var}/{DAMAGED}"), "damaged").unwrap();
    let other = format!("{VAR}/{OTHER_MACHINE}");
    let other_run = format!("{RUN}/{OTHER_MACHINE}");
    for path in [&other, &other_run] {
        folder(path);
        archived(path, 5, 90);
    }
    let others = (contents(&other), contents(&other_run));
    let doomed = [
        format!("{var}/{old}"),
        format!("{var}/{user}"),
        format!("{run_at}/{in_memory}"),
    ];
    let bytes = space(&doomed);
    let journal = FakeJournal::start();
    let request = trim_request("one_week", &[&old, &user, &in_memory]);

    let ran = run_with(
        &[&request.1],
        &[("PKEXEC_UID", "1000")],
        request.0.as_bytes(),
    );

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines(),
        [
            removed_line(&[&old, &user, &in_memory]),
            freed_line(3, bytes),
            OK_LINE.to_string()
        ]
    );
    for gone in &doomed {
        assert!(!there(gone), "{gone}");
    }
    for kept in [
        format!("{var}/{recent}"),
        active,
        format!("{var}/{DAMAGED}"),
    ] {
        assert!(there(&kept), "{kept}");
    }
    assert_eq!(others, (contents(&other), contents(&other_run)));
    let entries = journal.datagrams();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_fields(
        &entries[1],
        &[
            ("PRIORITY", "6"),
            ("TIDEWISE_CALLER_UID", "1000"),
            ("TIDEWISE_OUTCOME", "ok"),
            ("TIDEWISE_JOURNAL_AGE_DAYS", "7"),
            ("TIDEWISE_JOURNAL_REMOVED", "3"),
            ("TIDEWISE_JOURNAL_BYTES", &bytes.to_string()),
            ("TIDEWISE_SUMMARY", &request.1),
        ],
    );
    assert!(!entries[1].contains(".journal"), "{}", entries[1]);
}

/// journald's own vacuum took one of the confirmed files first.
#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_confirmed_file_that_is_already_gone_is_a_notice() {
    start();
    let old = archived(&var(), 1, 30);
    let gone = archived_name(2, now() - 40 * DAY);
    let bytes = space(&[format!("{}/{old}", var())]);
    let request = trim_request("two_weeks", &[&old, &gone]);
    let _journal = FakeJournal::start();

    let ran = run(&request.1, request.0.as_bytes());

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines(),
        [
            removed_line(&[&old]),
            freed_line(1, bytes),
            r#"{"notice":{"files_already_gone":1}}"#.to_string(),
            OK_LINE.to_string()
        ]
    );
}

/// The accepted limit of review 8.6 R-01: a file is judged by the entry written **last**. journald keeps a file in time
/// order (it rotates when the clock jumps back), so only another writer makes one like this.
#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_file_out_of_time_order_is_judged_by_the_entry_written_last() {
    start();
    let (first, newer, last) = (now() - 30 * DAY, now() - DAY, now() - 20 * DAY);
    let name = archived_name(1, first);
    let path = format!("{}/{name}", var());
    make_journal(&path, &[first, newer, last]);
    let request = trim_request("one_week", &[&name]);
    let _journal = FakeJournal::start();

    let ran = run(&request.1, request.0.as_bytes());

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert!(!there(&path));
}

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_machine_with_no_journal_folder_refuses_the_trim() {
    start();
    let old = archived(&var(), 1, 30);
    fs::rename(var(), format!("{ELSEWHERE}/var")).unwrap();
    remove_whatever(&run_folder());
    refused(
        &trim_request("one_week", &[&old]),
        &stopped("journal_folder_unusable"),
    );
    assert!(there(&format!("{ELSEWHERE}/var/{old}")));
}

// ---- refusals ----------------------------------------------------------------------------------------------

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_list_that_is_not_the_helpers_own_is_refused() {
    start();
    let old = archived(&var(), 1, 20);
    let older = archived(&var(), 2, 40);
    let recent = archived(&var(), 3, 1);
    refused(
        &trim_request("one_week", &[&old]),
        "\"transaction_changed\"",
    );
    refused(
        &trim_request("one_week", &[&old, &older, &recent]),
        "\"transaction_changed\"",
    );
    // A month: the 20-day file is not old enough for it.
    refused(
        &trim_request("one_month", &[&old, &older]),
        "\"transaction_changed\"",
    );
}

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_name_that_is_not_an_archived_file_is_refused() {
    start();
    let old = archived(&var(), 1, 30);
    make_journal(&format!("{}/system.journal", var()), &[now() - 60 * DAY]);
    fs::write(format!("{}/{DAMAGED}", var()), "damaged").unwrap();
    for name in ["system.journal", DAMAGED] {
        refused(
            &trim_request("one_week", &[&old, name]),
            r#"{"invalid":{"field":"files","index":1,"reason":"bad_file_name"}}"#,
        );
    }
}

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_linked_folder_or_a_linked_parent_is_refused() {
    for link in [var(), VAR.to_string(), run_folder()] {
        start();
        let old = archived(&var(), 1, 30);
        let in_memory = archived(&run_folder(), 2, 30);
        let moved = format!("{ELSEWHERE}/moved");
        fs::rename(&link, &moved).unwrap();
        symlink(&moved, &link).unwrap();
        refused(
            &trim_request("one_week", &[&old, &in_memory]),
            &stopped("journal_folder_linked"),
        );
        assert!(there(&format!("{}/{old}", var())), "{link}");
        assert!(there(&format!("{}/{in_memory}", run_folder())), "{link}");
    }
}

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_folder_that_is_not_roots_alone_to_write_is_refused() {
    let unusable = stopped("journal_folder_unusable");
    start();
    let old = archived(&var(), 1, 30);
    let request = trim_request("one_week", &[&old]);
    chown(var(), Some(1000), None).unwrap();
    refused(&request, &unusable);
    chown(var(), Some(0), None).unwrap();
    for mode in [0o2775, 0o757] {
        fs::set_permissions(var(), fs::Permissions::from_mode(mode)).unwrap();
        refused(&request, &unusable);
    }
    // With an ACL the group bits are its mask: a writable named entry shows there.
    fs::set_permissions(var(), fs::Permissions::from_mode(0o2755)).unwrap();
    assert!(Path::new("/usr/bin/setfacl").exists(), "no setfacl here");
    let set = Command::new("/usr/bin/setfacl")
        .args(["-m", "u:1000:rwx", &var()])
        .status()
        .unwrap();
    assert!(set.success());
    refused(&request, &unusable);

    // journald's own setgid folder, with a read-only ACL entry, is fine.
    let set = Command::new("/usr/bin/setfacl")
        .args(["-m", "u:1000:r-x,m::r-x", &var()])
        .status()
        .unwrap();
    assert!(set.success());
    let ran = run(&request.1, request.0.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert!(!there(&format!("{}/{old}", var())));
}

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_link_under_a_confirmed_name_is_refused_and_its_target_survives() {
    start();
    let old = archived(&var(), 1, 30);
    let precious = archived(ELSEWHERE, 2, 30);
    symlink(
        format!("{ELSEWHERE}/{precious}"),
        format!("{}/{precious}", var()),
    )
    .unwrap();
    refused(
        &trim_request("one_week", &[&old, &precious]),
        "\"transaction_changed\"",
    );
    assert!(there(&format!("{ELSEWHERE}/{precious}")));
    assert!(there(&format!("{}/{precious}", var())));
}

#[test]
#[ignore = "runs the helper as root: only inside the test container (tests/container/run.sh)"]
fn a_machine_id_that_is_not_one_refuses_the_trim() {
    start();
    let old = archived(&var(), 1, 30);
    fs::write("/etc/machine-id", "uninitialized\n").unwrap();
    refused(
        &trim_request("one_week", &[&old]),
        &stopped("journal_unreadable"),
    );
}
