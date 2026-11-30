//! WBS 6.25a, decision 0013: what the app may rely on to see that a job lock is held without opening the file.
//! A `flock` taken with the standard library shows in the world-readable `/proc/locks` as `FLOCK ... WRITE <pid>
//! <major>:<minor>:<inode>` (major and minor in hex), and the line is gone when the holder's descriptor is closed.
//!
//! Only inside the test container (`tests/container/run.sh`), like every test here.

use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;

mod common;
use common::*;

/// `maj:min:inode` as `/proc/locks` writes it, from `st_dev` and `st_ino` (Linux's `major()` and `minor()`).
fn lock_id(path: &str) -> String {
    let meta = fs::metadata(path).unwrap();
    let dev = meta.dev();
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    format!("{major:02x}:{minor:02x}:{}", meta.ino())
}

fn lines_for(id: &str) -> Vec<String> {
    fs::read_to_string("/proc/locks")
        .unwrap()
        .lines()
        .filter(|line| line.split_whitespace().any(|word| word == id))
        .map(str::to_string)
        .collect()
}

#[test]
#[ignore = "only inside the test container (tests/container/run.sh)"]
fn a_flock_shows_in_proc_locks_with_the_holders_pid_and_the_files_device_and_inode() {
    assert_inside_the_test_container();
    let path = "/run/tidewise-measure.lock";
    let file = File::create(path).unwrap();
    let id = lock_id(path);
    assert_eq!(lines_for(&id), Vec::<String>::new());

    file.try_lock().unwrap();
    let held = lines_for(&id);
    println!("{held:?}");
    assert_eq!(held.len(), 1, "{held:?}");
    let words: Vec<&str> = held[0].split_whitespace().collect();
    assert_eq!(words[1..4], ["FLOCK", "ADVISORY", "WRITE"]);
    assert_eq!(words[4], std::process::id().to_string());
    assert_eq!(words[5], id);

    drop(file);
    assert_eq!(lines_for(&id), Vec::<String>::new());
}
