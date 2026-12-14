//! Measurements before the Cleaner's deleting jobs (WBS 8.1 and 8.6, batch C; decision 0022): what
//! `journalctl --vacuum-time` judges an archived file by, what it does with damaged files and with no `--directory`,
//! and what pacman does when a cached package file it needs is removed.
//!
//! Inside the Tidewise test container only (`tests/container/run.sh cleaner_batch_c`). The first run of each test
//! prints what happened; the assertions at the end pin it, so a systemd or pacman upgrade that changes it shows up.

use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod common;
mod journal_files;
use common::*;
use journal_files::*;

const BASE: &str = "/tmp/batch-c";
const CACHE: &str = "/var/cache/pacman/pkg";

/// A journalctl run: exit code and both streams, without asserting that it worked.
fn journalctl_raw(args: &[&str]) -> (Option<i32>, String) {
    let ran = Command::new("/usr/bin/journalctl")
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .unwrap();
    (
        ran.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        ),
    )
}

fn fresh(folder: &str) {
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder).unwrap();
}

/// A journal file under the given name, made under a plain name first (journal-remote wants `.journal`).
fn journal_named(folder: &str, name: &str, times: &[u64]) -> String {
    let made = format!("{folder}/made.journal");
    make_journal(&made, times);
    let path = format!("{folder}/{name}");
    fs::rename(made, &path).unwrap();
    path
}

fn at(micros: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_micros(micros)
}

/// Sets only the given times (ctime and the birth time cannot be set from outside).
fn set_times(path: &str, modified: Option<u64>, accessed: Option<u64>) {
    let mut times = FileTimes::new();
    if let Some(time) = modified {
        times = times.set_modified(at(time));
    }
    if let Some(time) = accessed {
        times = times.set_accessed(at(time));
    }
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(times)
        .unwrap();
}

fn vacuum(folder: &str) -> String {
    journalctl_raw(&[&format!("--directory={folder}"), "--vacuum-time=5days"]).1
}

/// The name journald gives a file it moves aside: the time of the move, then a random number.
fn disposed_name(time: u64) -> String {
    format!(
        "system@{time:016x}-{:016x}.journal~",
        0x1234_5678_9abc_def0u64
    )
}

#[test]
#[ignore = "removes journal files: only inside the test container (tests/container/run.sh)"]
fn cleaner_batch_c_what_vacuum_time_judges_an_archived_file_by() {
    assert_inside_the_test_container();
    let now = now();
    let (old, new) = (now - 10 * DAY, now - DAY / 24);
    println!("=== FIXTURE batch-c-vacuum-judges.txt");
    println!(
        "{}",
        journalctl_raw(&["--version"])
            .1
            .lines()
            .next()
            .unwrap_or_default()
    );
    println!("vacuum is `--vacuum-time=5days`; 'old' is 10 days ago, 'new' is one hour ago");

    // (case, name time, entry time, mtime, atime)
    let cases = [
        ("A old name only", old, new, None, None),
        ("B old entry only", new, old, None, None),
        ("C old mtime only", new, new, Some(old), None),
        ("D old atime only", new, new, None, Some(old)),
        ("E old mtime and atime", new, new, Some(old), Some(old)),
        ("F everything new", new, new, None, None),
    ];
    let mut removed = Vec::new();
    for (case, name_time, entry_time, modified, accessed) in cases {
        let folder = format!("{BASE}/judge-{}", &case[..1]);
        fresh(&folder);
        let path = journal_named(&folder, &archived_name(1, name_time), &[entry_time]);
        set_times(&path, modified, accessed);
        let out = vacuum(&folder);
        let gone = !Path::new(&path).exists();
        println!("--- {case}: {}", if gone { "REMOVED" } else { "kept" });
        print!("{out}");
        removed.push(gone);
    }

    // Two files of one sequence, the older name on the higher sequence number (a clock that jumped back).
    let folder = format!("{BASE}/judge-order");
    fresh(&folder);
    let first = journal_named(&folder, &archived_name(1, new), &[new]);
    let second = journal_named(&folder, &archived_name(100, old), &[old]);
    let out = vacuum(&folder);
    let order = (!Path::new(&first).exists(), !Path::new(&second).exists());
    println!("--- G sequence 1 named new, sequence 100 named old: removed {order:?}");
    print!("{out}");
    println!("=== END FIXTURE");

    // D is not evidence about atime: opening the journal can renew an old atime before vacuum looks at it.
    assert_eq!(removed, [true, false, true, false, true, false]);
    assert_eq!(order, (false, false));
}

#[test]
#[ignore = "removes journal files: only inside the test container (tests/container/run.sh)"]
fn cleaner_batch_c_what_vacuum_does_with_disposed_journal_files() {
    assert_inside_the_test_container();
    let now = now();
    let (old, new) = (now - 10 * DAY, now - DAY / 24);
    println!("=== FIXTURE batch-c-vacuum-disposed.txt");
    // (case, name time, entry time, mtime)
    let cases = [
        ("A old name only", old, new, None),
        ("B old entry only", new, old, None),
        ("C old mtime only", new, new, Some(old)),
        ("D everything new", new, new, None),
    ];
    let mut removed = Vec::new();
    for (case, name_time, entry_time, modified) in cases {
        let folder = format!("{BASE}/disposed-{}", &case[..1]);
        fresh(&folder);
        let path = journal_named(&folder, &disposed_name(name_time), &[entry_time]);
        set_times(&path, modified, None);
        let out = vacuum(&folder);
        let gone = !Path::new(&path).exists();
        println!(
            "--- {case} (.journal~): {}",
            if gone { "REMOVED" } else { "kept" }
        );
        print!("{out}");
        removed.push(gone);
    }
    println!("=== END FIXTURE");
    assert_eq!(removed, [true, false, true, false]);
}

/// The kinds of damage, as changes to the bytes of a sound journal file.
fn damaged(kind: &str, sound: &[u8]) -> Vec<u8> {
    match kind {
        "empty" => Vec::new(),
        "short text" => b"not a journal\n".to_vec(),
        "zeros" => vec![0; 65536],
        "junk" => vec![0xab; 65536],
        "cut to 100 bytes" => sound[..100].to_vec(),
        "cut to 4096 bytes" => sound[..4096].to_vec(),
        "bad signature" => {
            let mut bytes = sound.to_vec();
            bytes[..8].copy_from_slice(b"XXXXXXXX");
            bytes
        }
        // `n_entries` in the header (offset 152, 8 bytes).
        "no entries" => {
            let mut bytes = sound.to_vec();
            bytes[152..160].fill(0);
            bytes
        }
        other => panic!("unknown kind {other}"),
    }
}

#[test]
#[ignore = "removes journal files: only inside the test container (tests/container/run.sh)"]
fn cleaner_batch_c_what_vacuum_and_header_do_with_damaged_files() {
    assert_inside_the_test_container();
    let now = now();
    let (old, new) = (now - 10 * DAY, now - DAY / 24);
    println!("=== FIXTURE batch-c-vacuum-damaged.txt");
    let kinds = [
        "empty",
        "short text",
        "zeros",
        "junk",
        "cut to 100 bytes",
        "cut to 4096 bytes",
        "bad signature",
        "no entries",
    ];
    let mut table = Vec::new();
    for kind in kinds {
        for disposed in [false, true] {
            for (age, name_time) in [("old", old), ("new", new)] {
                let shape = if disposed { ".journal~" } else { "archived" };
                let folder = format!("{BASE}/damaged");
                fresh(&folder);
                let name = if disposed {
                    disposed_name(name_time)
                } else {
                    archived_name(1, name_time)
                };
                let path = journal_named(&folder, &name, &[new]);
                let bytes = damaged(kind, &fs::read(&path).unwrap());
                fs::write(&path, bytes).unwrap();

                let (code, header) = journalctl_raw(&[&format!("--file={path}"), "--header"]);
                // The header of a damaged file is read first; put back anything that reading it moved.
                set_times(&path, Some(now), Some(now));
                let out = vacuum(&folder);
                let gone = !Path::new(&path).exists();
                let verdict = if gone { "REMOVED" } else { "kept" };
                println!("--- {kind}, {shape}, {age} name: {verdict}; --header exit {code:?}");
                for line in header.lines().take(4) {
                    println!("    header: {line}");
                }
                print!("{out}");
                table.push((kind, shape, age, gone));
            }
        }
    }
    println!("=== END FIXTURE");

    // A file with a new name that went anyway was not judged by time at all.
    let went_while_new: Vec<(&str, &str)> = table
        .iter()
        .filter(|(_, _, age, gone)| *age == "new" && *gone)
        .map(|(kind, shape, _, _)| (*kind, *shape))
        .collect();
    let stayed_while_old: Vec<(&str, &str)> = table
        .iter()
        .filter(|(_, _, age, gone)| *age == "old" && !*gone)
        .map(|(kind, shape, _, _)| (*kind, *shape))
        .collect();
    println!("new name, removed: {went_while_new:?}");
    println!("old name, kept: {stayed_while_old:?}");
    let expected: Vec<(&str, &str)> = [
        "empty",
        "short text",
        "zeros",
        "cut to 100 bytes",
        "no entries",
    ]
    .iter()
    .flat_map(|kind| [(*kind, "archived"), (*kind, ".journal~")])
    .collect();
    assert_eq!(went_while_new, expected, "removed at any age");
    assert!(stayed_while_old.is_empty(), "every old-named file goes");
}

#[test]
#[ignore = "removes journal files: only inside the test container (tests/container/run.sh)"]
fn cleaner_batch_c_vacuum_without_a_directory() {
    assert_inside_the_test_container();
    let machine = "0123456789abcdef0123456789abcdef";
    let other = "fedcba9876543210fedcba9876543210";
    fs::write("/etc/machine-id", format!("{machine}\n")).unwrap();
    let now = now();
    let (old, new) = (now - 10 * DAY, now - DAY / 24);
    let folders = [
        ("this machine, /var", format!("/var/log/journal/{machine}")),
        ("this machine, /run", format!("/run/log/journal/{machine}")),
        ("other machine, /var", format!("/var/log/journal/{other}")),
        ("other machine, /run", format!("/run/log/journal/{other}")),
        (
            "namespace, /var",
            format!("/var/log/journal/{machine}.extra"),
        ),
    ];
    let mut files = Vec::new();
    for (label, folder) in &folders {
        fresh(folder);
        let old_file = journal_named(folder, &archived_name(1, old), &[old]);
        journal_named(folder, "system.journal", &[new]);
        files.push((*label, old_file));
    }

    let (code, out) = journalctl_raw(&["--vacuum-time=5days"]);

    println!("=== FIXTURE batch-c-vacuum-no-directory.txt");
    println!("as root, `journalctl --vacuum-time=5days`, exit {code:?}");
    print!("{out}");
    let mut removed = Vec::new();
    for (label, file) in &files {
        let gone = !Path::new(file).exists();
        println!("--- {label}: {}", if gone { "REMOVED" } else { "kept" });
        removed.push(gone);
    }
    println!("=== END FIXTURE");
    for (_, folder) in &folders {
        let _ = fs::remove_dir_all(folder);
    }
    // Under /run another machine's folder is vacuumed too; under /var it is not.
    assert_eq!(removed, [true, true, false, true, false]);
}

// ---- the package cache (question 53: pacman and a removed file) ------------------------------------------------

/// pacman with both streams in one file, in the order it wrote them.
fn pacman_in_order(args: &[&str]) -> (Option<i32>, String) {
    let log = "/tmp/batch-c-pacman.log";
    let out = File::create(log).unwrap();
    let status = Command::new("/usr/bin/stdbuf")
        .args(["-oL", "-eL", "/usr/bin/pacman"])
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .status()
        .unwrap();
    (status.code(), fs::read_to_string(log).unwrap())
}

fn empty_cache() {
    fresh(CACHE);
}

fn cached(name: &str) -> String {
    format!("{CACHE}/{name}-1.0-1-any.pkg.tar.zst")
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_batch_c_a_cached_file_removed_before_an_install() {
    assert_inside_the_test_container();
    reset_world();
    empty_cache();
    let name = "tidewise-dummy-hello";
    println!("=== FIXTURE batch-c-removed-before.txt");

    let (code, out) = pacman_in_order(&["-Sw", "--noconfirm", "--", name]);
    println!(
        "--- `-Sw` to fill the cache: exit {code:?}; file there: {}",
        Path::new(&cached(name)).exists()
    );
    print!("{out}");
    fs::remove_file(cached(name)).unwrap();
    let (code, out) = pacman_in_order(&["-S", "--noconfirm", "--", name]);
    let fetched_again = Path::new(&cached(name)).exists();
    println!(
        "--- removed, then `-S` with the server reachable: exit {code:?}; file back: {fetched_again}"
    );
    print!("{out}");
    assert!(code == Some(0) && fetched_again && installed_version(name).is_some());

    // The same with a server that cannot be reached: what a machine with no network would see.
    reset_world();
    empty_cache();
    assert!(pacman(&["-Sw", "--noconfirm", "--", name]).status.success());
    fs::remove_file(cached(name)).unwrap();
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let broken = "/tmp/batch-c-pacman.conf";
    fs::write(
        broken,
        conf.replace(
            "Server = file:///srv/tidewise-test",
            "Server = file:///nowhere",
        ),
    )
    .unwrap();
    let before = package_list();
    let (code, out) = pacman_in_order(&["--config", broken, "-S", "--noconfirm", "--", name]);
    println!(
        "--- removed, then `-S` with the server unreachable: exit {code:?}; `pacman -Q` changed: {}",
        package_list() != before
    );
    print!("{out}");
    println!("=== END FIXTURE");
    assert!(code != Some(0));
    assert_eq!(package_list(), before, "nothing was changed");
    reset_world();
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_batch_c_a_cached_file_removed_during_a_transaction() {
    assert_inside_the_test_container();
    reset_world();
    empty_cache();
    let (app, lib) = ("tidewise-dummy-app", "tidewise-dummy-lib");
    assert!(pacman(&["-Sw", "--noconfirm", "--", app]).status.success());
    assert!(Path::new(&cached(app)).exists() && Path::new(&cached(lib)).exists());
    let hooks = "/etc/pacman.d/hooks";
    fs::create_dir_all(hooks).unwrap();
    let hook = format!("{hooks}/zz-tidewise-test.hook");
    fs::write(
        &hook,
        format!(
            "[Trigger]\nOperation = Install\nType = Package\nTarget = {app}\n\n\
             [Action]\nDescription = TIDEWISE TEST: removing the cached file of {app} now\n\
             When = PreTransaction\nExec = /usr/bin/rm -v {}\n",
            cached(app)
        ),
    )
    .unwrap();

    let (code, out) = pacman_in_order(&["-S", "--noconfirm", "--", app]);
    let _ = fs::remove_file(&hook);

    println!("=== FIXTURE batch-c-removed-during.txt");
    println!(
        "`pacman -S {app}`, both cached already; a PreTransaction hook removes {app}'s cached file"
    );
    println!("exit {code:?}");
    print!("{out}");
    println!(
        "--- installed afterwards: {lib}: {:?}; {app}: {:?}",
        installed_version(lib),
        installed_version(app)
    );
    for name in [lib, app] {
        let file = format!("/usr/share/tidewise-test/{name}.txt");
        println!("--- {file} is there: {}", Path::new(&file).exists());
        let check = pacman(&["-Qk", "--", name]);
        println!(
            "--- `pacman -Qk {name}`: exit {:?}\n{}{}",
            check.status.code(),
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
    }
    let app_file_there = Path::new(&format!("/usr/share/tidewise-test/{app}.txt")).exists();
    let app_recorded = installed_version(app).is_some();
    println!(
        "--- db.lck left behind: {}",
        Path::new("/var/lib/pacman/db.lck").exists()
    );
    println!("=== END FIXTURE");

    // The order of pacman's lines: the integrity check comes before the hook.
    let integrity = out
        .find("checking package integrity")
        .expect("integrity check line");
    let hooked = out.find("TIDEWISE TEST").expect("the hook's line");
    assert!(
        integrity < hooked,
        "the hook ran before the integrity check"
    );
    assert_eq!(code, Some(1));
    assert!(app_recorded, "pacman records it as installed");
    assert!(!app_file_there, "but its file is not there");
    reset_world();
}
