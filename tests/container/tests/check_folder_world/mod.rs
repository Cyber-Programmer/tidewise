//! The world of the WBS 6.22 measurement, shared by `pacman_check_folder.rs` and `pacman_check_folder_locked.rs`:
//! a check folder of its own whose `sync` and `local` are links to pacman's real database, and, to compare with, a
//! copy made the way the helper's install check makes it today.
//!
//! Nothing here removes anything, and no `db.lck` is ever removed: each test file runs in its own fresh container, so
//! every test only makes new folders (and does not call `reset_world`, which does remove).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use crate::common::*;

/// Stands for the helper's `/run/tidewise-helper-lists/`: root's, 0711.
pub const BASE: &str = "/run/tw-measure";
pub const REAL_LOCAL: &str = "/var/lib/pacman/local";
pub const REAL_LOCK: &str = "/var/lib/pacman/db.lck";
pub const REAL_CACHE: &str = "/var/cache/pacman/pkg";
const LOG: &str = "/var/log/pacman.log";

/// Installing it asks nothing; it is in no cache.
pub const PLAIN: &str = "tidewise-test/tidewise-dummy-hello";
/// Installing it with nothing else named makes pacman ask which provider.
pub const ASKS: &str = "tidewise-test/tidewise-dummy-needs-virtual";
/// No repository has it.
pub const MISSING: &str = "tidewise-test/tidewise-dummy-does-not-exist";

fn make(path: &str, mode: u32) {
    DirBuilder::new()
        .mode(mode)
        .create(path)
        .unwrap_or_else(|error| panic!("mkdir {path}: {error}"));
    assert_eq!(mode_of(path), mode, "{path}");
}

/// The measurement is only worth something with the sandbox's download user set, as on a real system.
pub fn setup() {
    assert_inside_the_test_container();
    let user = Command::new("/usr/bin/pacman-conf")
        .arg("DownloadUser")
        .env_clear()
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&user.stdout).trim(), "alpm");
    if !Path::new(BASE).exists() {
        make(BASE, 0o711);
    }
    assert!(!Path::new(REAL_LOCK).exists() || fs::symlink_metadata(REAL_LOCK).unwrap().is_file());
}

/// The proposed folder: new, 0700, with the two links and its own empty cache.
pub fn check_folder(name: &str) -> String {
    let dir = format!("{BASE}/{name}");
    make(&dir, 0o700);
    symlink(REAL_LOCAL, format!("{dir}/local")).unwrap();
    symlink(REAL_SYNC, format!("{dir}/sync")).unwrap();
    make(&format!("{dir}/cache"), 0o700);
    dir
}

/// What the helper does today: its 0711 folder, the `local` link, a 0711 `sync/` holding copies of the real lists with
/// their times, and an empty cache folder. (The cache sits inside, as today.)
pub fn copied_folder(name: &str) -> String {
    let dir = format!("{BASE}/{name}");
    make(&dir, 0o711);
    symlink(REAL_LOCAL, format!("{dir}/local")).unwrap();
    make(&format!("{dir}/sync"), 0o711);
    let mut copied = 0;
    for entry in fs::read_dir(REAL_SYNC).unwrap().flatten() {
        let list = entry.file_name().into_string().unwrap();
        if !(list.ends_with(".db") || list.ends_with(".db.sig")) {
            continue;
        }
        let to = format!("{dir}/sync/{list}");
        fs::copy(entry.path(), &to).unwrap();
        let written = entry.metadata().unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&to)
            .unwrap()
            .set_modified(written)
            .unwrap();
        copied += 1;
    }
    assert!(copied > 0, "the image has no package lists");
    make(&format!("{dir}/cache"), 0o700);
    dir
}

/// The exact `CheckInstall` command line of `crates/helper/src/pacman_args.rs`, with `dir` as the database folder and
/// `dir/cache/` as its cache, and the helper's environment.
pub fn check_command(dir: &str, target: &str) -> Command {
    let mut command = Command::new("/usr/bin/pacman");
    command
        .arg("-Sw")
        .args(["--dbpath", &format!("{dir}/")])
        .args(["--cachedir", &format!("{dir}/cache/")])
        .args(["--logfile", "/dev/null", "--", target])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

pub fn run_check(dir: &str, target: &str) -> Output {
    check_command(dir, target).output().unwrap()
}

/// Exit status, stdout and stderr, as one value to compare.
pub fn said(output: &Output) -> (Option<i32>, String, String) {
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// One entry: mode, owner, size, modification and change times, and the content (a file's sha256, a link's target).
type Entry = (u32, u32, u64, i64, i64, i64, i64, String);

/// `path` and everything under it. Links are not followed. A name that appeared and went again still shows: it changes
/// its folder's times.
fn listing_into(path: &Path, into: &mut BTreeMap<String, Entry>) {
    let meta = fs::symlink_metadata(path).unwrap();
    let kind = meta.file_type();
    let content = if kind.is_file() {
        sha256(path.to_str().unwrap())
    } else if kind.is_symlink() {
        fs::read_link(path).unwrap().display().to_string()
    } else {
        String::new()
    };
    into.insert(
        path.display().to_string(),
        (
            meta.mode(),
            meta.uid(),
            meta.size(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
            content,
        ),
    );
    if kind.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            listing_into(&entry.unwrap().path(), into);
        }
    }
}

/// Everything a check could do harm to: all of `/var/lib/pacman` (the folder itself, so a real `db.lck` made and taken
/// away again would show; `sync/` and `local/` with every file), the real package cache and `pacman.log`.
pub fn real_side() -> BTreeMap<String, Entry> {
    let mut found = BTreeMap::new();
    for root in ["/var/lib/pacman", REAL_CACHE, LOG] {
        listing_into(Path::new(root), &mut found);
    }
    assert!(found.contains_key(REAL_SYNC));
    found
}

/// The names directly in `dir`, sorted.
pub fn names_in(dir: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The check folder after a run that ended by itself: the three things it was made with, links unchanged, cache empty.
pub fn assert_folder_as_made(dir: &str) {
    assert_eq!(names_in(dir), ["cache", "local", "sync"], "{dir}");
    assert_eq!(mode_of(dir), 0o700);
    assert_eq!(
        fs::read_link(format!("{dir}/local")).unwrap(),
        Path::new(REAL_LOCAL)
    );
    assert_eq!(
        fs::read_link(format!("{dir}/sync")).unwrap(),
        Path::new(REAL_SYNC)
    );
    assert_eq!(mode_of(&format!("{dir}/cache")), 0o700);
    assert!(names_in(&format!("{dir}/cache")).is_empty(), "{dir}/cache");
}
