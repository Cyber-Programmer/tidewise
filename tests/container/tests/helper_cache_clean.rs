//! The helper's package cache clean, end to end (WBS 8.1, decision 0022, threat T-20): the real `tidewise-helper` as
//! real root, on the real `/var/cache/pacman/pkg`, inside the Tidewise test container. A clean that removes exactly the
//! confirmed list, and every way it refuses or stops.
//!
//! The helper judges cached files by their names, so most files here are stand-ins with package names. The installed
//! package is real and its own cached file is pacman's download.
//!
//! Real pacman, as root: only inside the test container (`tests/container/run.sh`).

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

mod common;
use common::*;

const CACHE: &str = "/var/cache/pacman/pkg";
const CONF: &str = "/etc/pacman.conf";
const LOCK: &str = "/var/lib/pacman/db.lck";
const WORLD: &str = "/tmp/cache-clean-world";
const PRECIOUS: &str = "/tmp/cache-clean-world/precious";
const APP: &str = "tidewise-dummy-hello";
const OK_LINE: &str = "{\"finished\":\"ok\"}";
const KEEP_CURRENT: &str = "CleanMethod = KeepCurrent";

fn file(name: &str, version: &str) -> String {
    format!("{name}-{version}-1-any.pkg.tar.zst")
}

fn at(name: &str) -> String {
    format!("{CACHE}/{name}")
}

fn there(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn put(name: &str) {
    fs::write(at(name), "a stand-in").unwrap();
}

fn names_in(folder: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// An empty cache, the standard configuration, `APP` installed from the test repository (so its own file is in the
/// cache) and a file outside the cache that nothing may touch.
fn start() {
    assert_inside_the_test_container();
    let conf = fs::read_to_string(CONF).unwrap();
    // What an earlier test added: its folders, the real cache named beside one of them, and `CleanMethod`.
    let real_cache = format!("CacheDir = {CACHE}/");
    let ours: String = conf
        .lines()
        .filter(|line| !line.contains(WORLD) && *line != real_cache && *line != KEEP_CURRENT)
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(CONF, ours).unwrap();
    reset_world();
    let _ = fs::remove_dir_all(WORLD);
    fs::create_dir_all(WORLD).unwrap();
    fs::write(PRECIOUS, "keep me").unwrap();
    let _ = fs::remove_dir_all(CACHE);
    fs::create_dir_all(CACHE).unwrap();
    fs::set_permissions(CACHE, fs::Permissions::from_mode(0o755)).unwrap();
    let installed = run_pacman(&["-S", "--noconfirm", "--", APP]);
    assert_eq!(
        installed.code, 0,
        "{}{}",
        installed.stdout, installed.stderr
    );
}

/// The installed version of `APP` as a cached file.
fn installed_file() -> String {
    let version = installed_version(APP).unwrap();
    let name = format!("{APP}-{version}-any.pkg.tar.zst");
    assert!(there(&at(&name)), "{:?}", names_in(CACHE));
    name
}

/// Three older files of `APP` (the oldest with a signature), one of a removed package (with one), a part file and a
/// download folder. Returns (the older files, oldest first, and the removed package's file).
fn usual() -> (Vec<String>, String) {
    let old: Vec<String> = ["0.1", "0.2", "0.3"]
        .iter()
        .map(|version| file(APP, version))
        .collect();
    let gone = file("tidewise-dummy-gone", "1.0");
    for name in old.iter().chain([&gone]) {
        put(name);
    }
    put(&format!("{}.sig", old[0]));
    put(&format!("{gone}.sig"));
    put(&format!("{}.part", file("tidewise-dummy-half", "1.0")));
    fs::create_dir(at("download-AbCd12")).unwrap();
    (old, gone)
}

/// (the JSON of a clean request, the summary the helper must be given in argv).
fn clean_request(keep: u8, old_versions: &[String], removed_apps: &[String]) -> (String, String) {
    let list = |names: &[String]| {
        let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
        quoted.join(",")
    };
    let json = format!(
        r#"{{"protocol_version":4,"action":{{"clean_package_cache":{{"keep":{keep},"old_versions":[{}],"removed_apps":[{}]}}}}}}"#,
        list(old_versions),
        list(removed_apps)
    );
    let parts: Vec<String> = [
        (old_versions.len(), "old version file"),
        (removed_apps.len(), "removed app file"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, what)| format!("{count} {what}{}", if count == 1 { "" } else { "s" }))
    .collect();
    let summary = format!(
        "clean package cache of {} (keep {keep})",
        parts.join(" and ")
    );
    (json, summary)
}

fn stopped(reason: &str) -> String {
    format!(r#"{{"helper_stopped":"{reason}"}}"#)
}

/// The line of a folder that was left out, its path as `pacman-conf` prints it.
fn skipped_line(path: &str, reason: &str) -> String {
    format!(r#"{{"folder_skipped":{{"path":"{path}","reason":"{reason}"}}}}"#)
}

/// The line of the removed files, in the helper's order (by name).
fn removed_line(names: &[&str]) -> String {
    let mut names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    names.sort();
    format!(r#"{{"removed_files":{{"names":[{}]}}}}"#, names.join(","))
}

fn freed_line(ran: &Ran) -> &str {
    ran.lines()
        .into_iter()
        .find(|line| line.starts_with("{\"freed\""))
        .unwrap_or_else(|| panic!("no freed line: {}{}", ran.stdout, ran.stderr))
}

/// The helper's run of a request it must refuse: the error it ends with, and nothing changed.
fn refused(request: &(String, String), error: &str) {
    refused_after(&[], request, error);
}

/// `refused`, with the lines that come before the result.
fn refused_after(before_it: &[String], request: &(String, String), error: &str) {
    let journal = FakeJournal::start();
    let before = snapshot();
    let ran = run(&request.1, request.0.as_bytes());
    assert_eq!(ran.status.code(), Some(1), "{}\n{}", ran.stdout, ran.stderr);
    let mut lines = before_it.to_vec();
    lines.push(format!("{{\"finished\":{{\"error\":{error}}}}}"));
    assert_eq!(ran.lines(), lines, "{}", ran.stderr);
    let after = snapshot();
    assert_eq!(differences(&before, &after), Vec::<String>::new());
    let entries = journal.datagrams();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_fields(&entries[1], &[("PRIORITY", "4")]);
}

fn files_in_freed_line(line: &str) -> u32 {
    let after = line.split("\"files\":").nth(1).unwrap_or_else(|| {
        panic!("not a freed line: {line}");
    });
    after.split(',').next().unwrap().parse().unwrap()
}

// ---- the clean that goes through ---------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_clean_removes_exactly_the_confirmed_list_and_pacman_still_works() {
    start();
    let (old, gone) = usual();
    let installed = installed_file();
    let doomed = [
        old[0].clone(),
        format!("{}.sig", old[0]),
        old[1].clone(),
        old[2].clone(),
        gone.clone(),
        format!("{gone}.sig"),
    ];
    let bytes: u64 = doomed
        .iter()
        .map(|name| fs::metadata(at(name)).unwrap().blocks() * 512)
        .sum();
    let expected: Vec<String> = names_in(CACHE)
        .into_iter()
        .filter(|name| !doomed.contains(name))
        .collect();
    let packages = package_list();
    let journal = FakeJournal::start();
    let request = clean_request(1, &old, std::slice::from_ref(&gone));

    let ran = run_with(
        &[&request.1],
        &[("PKEXEC_UID", "1000")],
        request.0.as_bytes(),
    );

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines(),
        [
            removed_line(&[&old[0], &old[1], &old[2], &gone]),
            format!(r#"{{"freed":{{"files":4,"bytes":{bytes},"linked_files":0}}}}"#),
            OK_LINE.to_string()
        ]
    );
    assert_eq!(names_in(CACHE), expected);
    assert!(expected.contains(&installed));
    assert_eq!(package_list(), packages);
    assert!(!there(LOCK));
    let entries = journal.datagrams();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_fields(
        &entries[1],
        &[
            ("PRIORITY", "6"),
            ("TIDEWISE_CALLER_UID", "1000"),
            ("TIDEWISE_OUTCOME", "ok"),
            ("TIDEWISE_KEEP", "1"),
            ("TIDEWISE_CACHE_REMOVED", "4"),
            ("TIDEWISE_CACHE_BYTES", &bytes.to_string()),
            ("TIDEWISE_SUMMARY", &request.1),
        ],
    );
    assert!(!entries[1].contains(".pkg.tar"), "{}", entries[1]);
    let again = run_pacman(&["-S", "--noconfirm", "--", APP]);
    assert_eq!(again.code, 0, "{}{}", again.stdout, again.stderr);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn keep_three_takes_only_what_is_older_than_the_newest_three() {
    start();
    let (old, _) = usual();
    let _journal = FakeJournal::start();
    // The newest three of APP are 0.2, 0.3 and the installed one.
    let request = clean_request(3, &old[..1], &[]);
    let ran = run(&request.1, request.0.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(files_in_freed_line(freed_line(&ran)), 1);
    assert!(!there(&at(&old[0])) && !there(&at(&format!("{}.sig", old[0]))));
    assert!(there(&at(&old[1])) && there(&at(&old[2])));
    assert!(
        there(&at(&file("tidewise-dummy-gone", "1.0"))),
        "not ticked"
    );
}

// ---- refused, with nothing removed ------------------------------------------------------------------------

/// Review 8.1 R-01: with `CleanMethod = KeepCurrent` the version a sync database names stays, though nothing of that
/// package is installed here: the case of a cache shared with another machine.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn keep_current_keeps_what_a_sync_database_names() {
    start();
    let listed = run_pacman(&["-Sl"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    // A package of the lists that is not installed.
    let line = listed
        .stdout
        .lines()
        .find(|line| !line.ends_with(']'))
        .unwrap();
    let mut words = line.split(' ').skip(1);
    let (name, version) = (words.next().unwrap(), words.next().unwrap());
    let current = format!("{name}-{version}-any.pkg.tar.zst");
    let outdated = file(name, "0.0.1");
    put(&current);
    put(&outdated);
    let conf = fs::read_to_string(CONF).unwrap();
    fs::write(
        CONF,
        conf.replacen("[options]\n", &format!("[options]\n{KEEP_CURRENT}\n"), 1),
    )
    .unwrap();

    refused(
        &clean_request(1, &[], &[current.clone(), outdated.clone()]),
        "\"transaction_changed\"",
    );
    let request = clean_request(1, &[], std::slice::from_ref(&outdated));
    let ran = run(&request.1, request.0.as_bytes());

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert!(there(&at(&current)), "{:?}", names_in(CACHE));
    assert!(!there(&at(&outdated)));
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_linked_or_unsafe_cache_folder_is_refused() {
    start();
    let (old, gone) = usual();
    let request = clean_request(1, &old, std::slice::from_ref(&gone));
    let conf = fs::read_to_string(CONF).unwrap();
    let cache_dir = |path: &str| {
        let changed = conf.replacen("[options]", &format!("[options]\nCacheDir = {path}"), 1);
        fs::write(CONF, changed).unwrap();
    };
    // The folder itself is a link, then a folder above it is one. Both point at the real cache.
    symlink(CACHE, format!("{WORLD}/folder-link")).unwrap();
    symlink("/var/cache/pacman", format!("{WORLD}/parent-link")).unwrap();
    for path in ["folder-link/", "parent-link/pkg/"] {
        let folder = format!("{WORLD}/{path}");
        cache_dir(&folder);
        refused_after(
            &[skipped_line(&folder, "linked")],
            &request,
            &stopped("cache_folder_linked"),
        );
    }
    fs::write(CONF, &conf).unwrap();

    fs::set_permissions(CACHE, fs::Permissions::from_mode(0o775)).unwrap();
    let unusable = [skipped_line(&format!("{CACHE}/"), "unusable")];
    refused_after(&unusable, &request, &stopped("cache_folder_unusable"));
    fs::set_permissions(CACHE, fs::Permissions::from_mode(0o755)).unwrap();
    chown(CACHE, Some(65534), None).unwrap();
    refused_after(&unusable, &request, &stopped("cache_folder_unusable"));
    chown(CACHE, Some(0), None).unwrap();
    for name in old.iter().chain([&gone]) {
        assert!(there(&at(name)), "{name}");
    }
}

/// Review 8.1 R-07: a second cache folder that is not root's is named and left; the good one is cleaned.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn one_unusable_folder_is_skipped_and_the_others_are_cleaned() {
    start();
    let gone = file("tidewise-dummy-gone", "1.0");
    put(&gone);
    let theirs = format!("{WORLD}/theirs/");
    fs::create_dir(&theirs).unwrap();
    fs::write(format!("{theirs}{gone}"), "theirs").unwrap();
    chown(&theirs, Some(65534), None).unwrap();
    let conf = fs::read_to_string(CONF).unwrap();
    let both = format!("[options]\nCacheDir = {theirs}\nCacheDir = {CACHE}/");
    fs::write(CONF, conf.replacen("[options]", &both, 1)).unwrap();
    let _journal = FakeJournal::start();
    let request = clean_request(3, &[], std::slice::from_ref(&gone));

    let ran = run(&request.1, request.0.as_bytes());

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines()[..2],
        [skipped_line(&theirs, "unusable"), removed_line(&[&gone])]
    );
    assert!(!there(&at(&gone)));
    assert!(there(&format!("{theirs}{gone}")));
}

/// Review 8.1 R-01: a folder `repo-add` made a database in is named and left, its own packages included.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_folder_that_holds_a_repository_is_skipped() {
    start();
    let gone = file("tidewise-dummy-gone", "1.0");
    put(&gone);
    let repo = format!("{WORLD}/repo/");
    fs::create_dir(&repo).unwrap();
    fs::set_permissions(&repo, fs::Permissions::from_mode(0o755)).unwrap();
    let package = format!("{repo}{}", installed_file());
    fs::copy(at(&installed_file()), &package).unwrap();
    let made = std::process::Command::new("/usr/bin/repo-add")
        .args([&format!("{repo}own.db.tar.gz"), &package])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    fs::write(format!("{repo}{gone}"), "the repository's").unwrap();
    let conf = fs::read_to_string(CONF).unwrap();
    let both = format!("[options]\nCacheDir = {repo}\nCacheDir = {CACHE}/");
    fs::write(CONF, conf.replacen("[options]", &both, 1)).unwrap();
    let before = names_in(&repo);
    let _journal = FakeJournal::start();
    let request = clean_request(3, &[], std::slice::from_ref(&gone));

    let ran = run(&request.1, request.0.as_bytes());

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines()[..2],
        [
            skipped_line(&repo, "holds_repository"),
            removed_line(&[&gone])
        ]
    );
    assert!(!there(&at(&gone)));
    assert_eq!(names_in(&repo), before);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn more_than_sixteen_cache_folders_refuses_the_clean() {
    start();
    let gone = file("tidewise-dummy-gone", "1.0");
    put(&gone);
    let conf = fs::read_to_string(CONF).unwrap();
    let many: String = (0..17)
        .map(|n| format!("CacheDir = {WORLD}/c{n}/\n"))
        .collect();
    fs::write(
        CONF,
        conf.replacen("[options]\n", &format!("[options]\n{many}"), 1),
    )
    .unwrap();

    refused(
        &clean_request(3, &[], std::slice::from_ref(&gone)),
        &stopped("too_many_cache_folders"),
    );
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_lock_that_is_already_there_refuses_the_clean() {
    start();
    let (old, gone) = usual();
    fs::write(LOCK, "").unwrap();
    refused(&clean_request(1, &old, &[gone]), "\"database_locked\"");
    assert!(there(LOCK), "the helper must not touch the lock");
    fs::remove_file(LOCK).unwrap();
}

/// The file was swapped for a link after the app showed its list: the helper's own list no longer has it.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_link_planted_before_the_helper_runs_refuses_the_whole_clean() {
    start();
    let (old, gone) = usual();
    let request = clean_request(1, &old, std::slice::from_ref(&gone));
    fs::remove_file(at(&old[1])).unwrap();
    symlink(PRECIOUS, at(&old[1])).unwrap();
    refused(&request, "\"transaction_changed\"");
    assert_eq!(fs::read_to_string(PRECIOUS).unwrap(), "keep me");
    assert!(there(&at(&old[0])));
}

// ---- things that happen while it removes -----------------------------------------------------------------

/// Enough files that the removals take a while: 5,000 packages, each with a signature.
fn many() -> Vec<String> {
    (0..5000)
        .map(|number| {
            let name = file(&format!("tidewise-dummy-gone{number:04}"), "1.0");
            put(&name);
            put(&format!("{name}.sig"));
            name
        })
        .collect()
}

/// Runs the helper and calls `change` as soon as the first of `names` is gone.
fn run_and_change(names: &[String], change: impl FnOnce()) -> Ran {
    let request = clean_request(3, &[], names);
    let mut child = spawn(HELPER, &[&request.1], &[], Stdio::piped(), Stdio::piped());
    let writer = feed(&mut child, request.0.as_bytes());
    let first = at(&names[0]);
    let started = Instant::now();
    while there(&first) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "nothing was removed"
        );
        std::hint::spin_loop();
    }
    change();
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    Ran {
        status: output.status,
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_lock_that_appears_midway_stops_the_clean() {
    start();
    let names = many();
    let journal = FakeJournal::start();
    let ran = run_and_change(&names, || fs::write(LOCK, "").unwrap());
    assert_eq!(ran.status.code(), Some(1), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();
    let removed = files_in_freed_line(freed_line(&ran));
    assert!(removed > 0 && removed < 5000, "{removed}");
    assert_eq!(
        lines[lines.len() - 1],
        format!(
            "{{\"finished\":{{\"error\":{}}}}}",
            stopped("lock_appeared")
        )
    );
    assert!(there(LOCK), "the helper must not touch the lock");
    assert!(there(&at(&names[4999])));
    let left = names.iter().filter(|name| there(&at(name))).count();
    // The package whose signature was about to go when the lock was seen counts as removed.
    assert_eq!(left, 5000 - removed as usize);
    let entries = journal.datagrams();
    assert_fields(
        &entries[1],
        &[
            ("PRIORITY", "4"),
            ("TIDEWISE_STOP_REASON", "lock_appeared"),
            ("TIDEWISE_CACHE_REMOVED", &removed.to_string()),
        ],
    );
    fs::remove_file(LOCK).unwrap();
}

/// Review 8.1 R-02: a package folder appearing in pacman's local database, with the lock gone again before the helper
/// looks, is what a quick `pacman -U` leaves behind.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_change_of_the_installed_list_midway_stops_the_clean() {
    const ENTRY: &str = "/var/lib/pacman/local/tidewise-stand-in-1-1";
    start();
    let names = many();
    let journal = FakeJournal::start();
    let ran = run_and_change(&names, || fs::create_dir(ENTRY).unwrap());
    fs::remove_dir(ENTRY).unwrap();
    assert_eq!(ran.status.code(), Some(1), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();
    let removed = files_in_freed_line(freed_line(&ran));
    assert!(removed > 0 && removed < 5000, "{removed}");
    assert_eq!(
        lines[lines.len() - 1],
        format!(
            "{{\"finished\":{{\"error\":{}}}}}",
            stopped("installed_list_changed")
        )
    );
    assert!(there(&at(&names[4999])));
    let entries = journal.datagrams();
    assert_fields(
        &entries[1],
        &[
            ("PRIORITY", "4"),
            ("TIDEWISE_STOP_REASON", "installed_list_changed"),
            ("TIDEWISE_CACHE_REMOVED", &removed.to_string()),
        ],
    );
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_link_swapped_in_while_it_removes_is_never_followed() {
    start();
    let names = many();
    let _journal = FakeJournal::start();
    let late = at(&names[4999]);
    let ran = run_and_change(&names, || {
        fs::remove_file(&late).unwrap();
        symlink(PRECIOUS, &late).unwrap();
    });
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(fs::read_to_string(PRECIOUS).unwrap(), "keep me");
    // The helper reached it after the swap: a link is not a package file, so it was left and said.
    assert!(there(&late), "{}", ran.stdout);
    assert!(
        ran.lines()
            .contains(&r#"{"notice":{"cache_files_left":1}}"#),
        "{}",
        ran.stdout
    );
}

/// A second name elsewhere keeps the data, so no space is claimed for it.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_hard_linked_file_is_removed_without_claiming_its_space() {
    start();
    let gone = file("tidewise-dummy-gone", "1.0");
    put(&gone);
    let other = format!("{WORLD}/other-name");
    fs::hard_link(at(&gone), &other).unwrap();
    let _journal = FakeJournal::start();
    let request = clean_request(3, &[], std::slice::from_ref(&gone));
    let ran = run(&request.1, request.0.as_bytes());
    assert_eq!(
        freed_line(&ran),
        r#"{"freed":{"files":0,"bytes":0,"linked_files":1}}"#,
        "{}",
        ran.stderr
    );
    assert!(!there(&at(&gone)));
    assert_eq!(fs::read_to_string(&other).unwrap(), "a stand-in");
    assert!(Path::new(&other).is_file());
}
