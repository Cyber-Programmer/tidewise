//! WBS 8.2: the Trash folders of a second disk, `$topdir/.Trash/$uid` and `$topdir/.Trash-$uid`, listed and emptied by
//! an ordinary user. The disk is a tmpfs that `run.sh` mounts for this file only; root sets it up and the test runs
//! itself again as uid 1000 (`setpriv`).
//!
//! Real files, as root: only inside the test container. Not part of CI.

use std::fs;
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use tidewise_container_tests::require_container;
use tidewise_core::free_space::{freed, measure};
use tidewise_core::mountinfo::{Mount, parse_mountinfo};
use tidewise_core::trash::{LOOK_LIMIT, Scan, Trash, empty_trash, scan_trash};
use tidewise_core::walk::Limits;

const PERSON: u32 = 1000;
const DISK: &str = "/mnt/tidewise-disk";
const AS_PERSON: &str = "TIDEWISE_AS_PERSON";
const NAME: &str = "app_trash_of_a_second_disk_is_emptied";

fn assert_inside_the_test_container() {
    let guard = require_container();
    assert!(
        guard.is_ok(),
        "refusing to run: {}",
        guard.err().map(|why| why.to_string()).unwrap_or_default()
    );
}

fn disk(below: &str) -> PathBuf {
    Path::new(DISK).join(below)
}

fn folder(below: &str, owner: u32, mode: u32) {
    let path = disk(below);
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    chown(&path, Some(owner), Some(owner)).unwrap();
}

fn file(below: &str, owner: u32, contents: &[u8]) {
    let path = disk(below);
    fs::write(&path, contents).unwrap();
    chown(&path, Some(owner), Some(owner)).unwrap();
}

/// One item with its info file in the Trash at `trash`.
fn put(trash: &str, name: &str, contents: &[u8]) {
    file(&format!("{trash}/files/{name}"), PERSON, contents);
    let info = format!("[Trash Info]\nPath={name}\nDeletionDate=2026-12-14T10:00:00\n");
    file(
        &format!("{trash}/info/{name}.trashinfo"),
        PERSON,
        info.as_bytes(),
    );
}

#[test]
#[ignore = "sets up another disk's Trash as root: only inside the test container (tests/container/run.sh)"]
fn app_trash_of_a_second_disk_is_emptied() {
    // In both halves: the second one deletes, and only an environment variable picks it.
    assert_inside_the_test_container();
    if std::env::var_os(AS_PERSON).is_some() {
        return empty_as_the_person();
    }
    folder(".Trash", 0, 0o1777);
    for trash in [".Trash/1000", ".Trash-1000"] {
        folder(trash, PERSON, 0o700);
        folder(&format!("{trash}/files"), PERSON, 0o700);
        folder(&format!("{trash}/info"), PERSON, 0o700);
    }
    put(".Trash/1000", "shared", b"one");
    put(".Trash-1000", "big", &vec![7; 200_000]);
    // A trashed folder with a file of root's in it: it cannot go completely.
    folder(".Trash-1000/files/mixed", PERSON, 0o755);
    file(".Trash-1000/files/mixed/mine", PERSON, b"mine");
    file(".Trash-1000/files/mixed/roots", 0, b"root's");

    let status = Command::new("/usr/bin/setpriv")
        .args([
            &format!("--reuid={PERSON}"),
            &format!("--regid={PERSON}"),
            "--clear-groups",
            "--",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([NAME, "--exact", "--ignored", "--nocapture"])
        .env(AS_PERSON, "1")
        .status()
        .unwrap();
    assert!(status.success());
}

fn empty_as_the_person() {
    let mounts: Vec<Mount> = parse_mountinfo(&fs::read("/proc/self/mountinfo").unwrap());
    let found: Trash = scan_trash(
        &Scan {
            home_trash: None,
            mounts: mounts.clone(),
            uid: PERSON,
            limits: Limits::default(),
            look_limit: LOOK_LIMIT,
        },
        Arc::new(|| Duration::ZERO),
    );
    let mut names: Vec<String> = found
        .items
        .iter()
        .map(|item| item.file_name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["big", "mixed", "shared"]);
    assert_eq!(
        found.items[0].original.as_deref().map(Path::parent),
        Some(Some(Path::new(DISK)))
    );

    let paths = [PathBuf::from(DISK)];
    let before = measure(&paths, &mounts);
    let done = empty_trash(&found, PERSON, &mut |_| {});
    let after = measure(&paths, &mounts);
    assert!(
        freed(&before, &after) >= 200_000,
        "{}",
        freed(&before, &after)
    );

    for item in &done.items {
        assert_eq!(item.gone, item.file_name != "mixed", "{:?}", item.file_name);
    }
    let mixed = done
        .items
        .iter()
        .find(|item| item.file_name == "mixed")
        .unwrap();
    assert_eq!((mixed.deleted.files, mixed.deleted.not_yours), (1, 1));
    assert!(disk(".Trash-1000/files/mixed/roots").exists());
    assert!(!disk(".Trash-1000/files/big").exists());
    assert!(!disk(".Trash-1000/info/big.trashinfo").exists());
    assert!(!disk(".Trash/1000/files/shared").exists());
}
