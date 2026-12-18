//! The scanner's tests. Each rule of decision 0023 and of WBS 9.1 has at least one.

use std::fs;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use rustix::fs::{CWD, Mode, OFlags, openat};

use super::*;
use crate::testing::TempDir;

fn open(path: &Path) -> OwnedFd {
    openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap()
}

fn scan_ask(path: &Path, ask: &Ask<'_>) -> Scan {
    let handle = open(path);
    scan(handle.as_fd(), ask, &AtomicBool::new(false), &mut |_| {}).unwrap()
}

fn scanned(path: &Path) -> Scan {
    scan_ask(path, &Ask::default())
}

/// The space an entry takes, read the plain way.
fn disk(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap().blocks() * 512
}

fn start(found: &Scan) -> Size {
    found
        .folders
        .first()
        .map(|folder| folder.size)
        .unwrap_or_default()
}

// ---- stage a: walking, sizes, links, owners, mount IDs ----

#[test]
fn bytes_include_the_folder_and_items_do_not() {
    let top = TempDir::new("sizes");
    let sub = top.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(top.path().join("a"), vec![0; 100]).unwrap();
    fs::write(sub.join("b"), vec![0; 5000]).unwrap();

    let found = scanned(top.path());
    let expected =
        disk(top.path()) + disk(&sub) + disk(&top.path().join("a")) + disk(&sub.join("b"));
    // Three entries below the start: a, sub and b. The start is not one of them.
    assert_eq!(
        start(&found),
        Size {
            bytes: expected,
            items: 3
        }
    );
    assert_eq!(found.counted, start(&found));
    assert_eq!(found.ended, Ended::Whole);
    assert!(found.complete());
}

#[test]
fn a_sparse_file_counts_its_blocks_and_not_its_length() {
    let top = TempDir::new("sparse");
    // A little real data, then a long hole.
    fs::write(top.path().join("sparse"), vec![1; 5000]).unwrap();
    let file = fs::OpenOptions::new()
        .write(true)
        .open(top.path().join("sparse"))
        .unwrap();
    file.set_len(10_000_000).unwrap();
    drop(file);
    let found = scanned(top.path());
    assert_eq!(start(&found).items, 1);
    assert_eq!(
        start(&found).bytes,
        disk(top.path()) + disk(&top.path().join("sparse"))
    );
    assert!(start(&found).bytes < 1_000_000, "{}", start(&found).bytes);
}

#[test]
fn a_link_is_counted_as_itself_and_never_followed() {
    let top = TempDir::new("links");
    let outside = TempDir::new("outside");
    fs::write(outside.path().join("big"), vec![0; 100_000]).unwrap();
    symlink(outside.path(), top.path().join("folder-link")).unwrap();
    symlink(outside.path().join("big"), top.path().join("file-link")).unwrap();

    let found = scanned(top.path());
    assert_eq!(start(&found).items, 2);
    assert_eq!(
        start(&found).bytes,
        disk(top.path())
            + disk(&top.path().join("folder-link"))
            + disk(&top.path().join("file-link"))
    );
    assert_eq!(found.folders.len(), 1, "a link to a folder is not a folder");
}

#[test]
fn a_file_with_two_names_is_sized_once_and_counted_twice() {
    let top = TempDir::new("hard");
    fs::write(top.path().join("a"), vec![0; 5000]).unwrap();
    fs::hard_link(top.path().join("a"), top.path().join("b")).unwrap();
    let found = scanned(top.path());
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()) + disk(&top.path().join("a")),
            items: 2
        }
    );
}

/// Counts what a plain walk with `std` sees, one device, hard links once. No question about owners.
fn plain_count(top: &Path) -> (u64, u64, bool) {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![top.to_path_buf()];
    let (mut bytes, mut items, mut foreign) = (disk(top), 0, false);
    let me = fs::metadata("/proc/self").unwrap().uid();
    let device = fs::symlink_metadata(top).unwrap().dev();
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.dev() != device {
                continue;
            }
            items += 1;
            foreign |= metadata.uid() != me;
            if metadata.is_dir() {
                pending.push(path);
            }
            if metadata.is_dir()
                || metadata.nlink() <= 1
                || seen.insert((metadata.dev(), metadata.ino()))
            {
                bytes += metadata.blocks() * 512;
            }
        }
    }
    (bytes, items, foreign)
}

/// `walk.rs` skips what belongs to someone else; the scanner must not. `/usr/bin` belongs to root.
#[test]
fn files_of_every_owner_are_counted() {
    let top = Path::new("/usr/bin");
    let (bytes, items, foreign) = plain_count(top);
    let me_is_root = fs::metadata("/proc/self").unwrap().uid() == 0;
    assert!(
        foreign || me_is_root,
        "the test needs files that are not mine"
    );
    let found = scanned(top);
    assert_eq!(start(&found), Size { bytes, items });
}

#[test]
fn the_plain_mount_id_gives_the_same_numbers_as_the_unique_one() {
    let top = TempDir::new("plain");
    fs::create_dir(top.path().join("sub")).unwrap();
    fs::write(top.path().join("sub/a"), vec![0; 3000]).unwrap();
    let unique = scanned(top.path());
    let plain = scan_ask(
        top.path(),
        &Ask {
            prefer_unique: false,
            ..Ask::default()
        },
    );
    assert!(matches!(plain.mount_id, MountId::Plain(_)));
    assert_eq!(start(&unique).items, 2);
    assert_eq!(plain.folders, unique.folders);
    assert_eq!(plain.counted, unique.counted);
}

#[test]
fn the_unique_mount_id_wins_when_the_kernel_gives_it() {
    assert_eq!(
        mount_id(STATX_MNT_ID_UNIQUE | STATX_MNT_ID, 7),
        Some(MountId::Unique(7))
    );
    assert_eq!(mount_id(STATX_MNT_ID_UNIQUE, 9), Some(MountId::Unique(9)));
}

#[test]
fn the_plain_mount_id_is_the_fallback() {
    // A kernel before 6.8 does not know the unique bit and answers with the plain one.
    assert_eq!(mount_id(STATX_MNT_ID, 7), Some(MountId::Plain(7)));
}

#[test]
fn with_no_mount_id_at_all_there_is_none_and_the_scan_refuses() {
    assert_eq!(mount_id(0, 7), None);
    assert_eq!(root_id(0, 7), Err(Refused::NoMountId));
    assert_eq!(root_id(STATX_MNT_ID, 7), Ok(MountId::Plain(7)));
}

#[test]
fn a_start_that_is_not_a_folder_is_refused() {
    let top = TempDir::new("file-start");
    let file = top.path().join("file");
    fs::write(&file, b"x").unwrap();
    let handle = openat(CWD, &file, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).unwrap();
    let result = scan(
        handle.as_fd(),
        &Ask::default(),
        &AtomicBool::new(false),
        &mut |_| {},
    );
    assert_eq!(result.err(), Some(Refused::NotAFolder));
}
