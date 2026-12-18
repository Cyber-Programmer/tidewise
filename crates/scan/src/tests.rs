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

// ---- stage b: kept levels, watched folders, skipped places ----

fn make(path: &Path, len: usize) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, vec![7; len]).unwrap();
}

fn watched_result(found: &Scan, index: usize) -> Option<Watched> {
    found.watched.get(index).copied()
}

fn names(found: &Scan) -> Vec<Vec<u8>> {
    found
        .folders
        .iter()
        .map(|folder| folder.name.clone())
        .collect()
}

#[test]
fn three_levels_are_kept_and_deeper_ones_are_added_to_them() {
    let top = TempDir::new("kept");
    let at = |below: &str| top.path().join(below);
    make(&at("l1/l2/l3/l4/file"), 5000);
    make(&at("l1/side"), 100);

    let found = scanned(top.path());
    assert_eq!(names(&found), [&b""[..], b"l1", b"l2", b"l3"]);
    let parents: Vec<_> = found.folders.iter().map(|folder| folder.parent).collect();
    assert_eq!(parents, [None, Some(0), Some(1), Some(2)]);
    let levels: Vec<_> = found.folders.iter().map(|folder| folder.level).collect();
    assert_eq!(levels, [0, 1, 2, 3]);
    // l4 and its file are deeper than the kept levels: they are inside l3's numbers.
    let sizes: Vec<_> = found.folders.iter().map(|folder| folder.size).collect();
    let (l3, l2) = (disk(&at("l1/l2/l3")), disk(&at("l1/l2")));
    let l3_total = l3 + disk(&at("l1/l2/l3/l4")) + disk(&at("l1/l2/l3/l4/file"));
    assert_eq!(
        sizes.get(3),
        Some(&Size {
            bytes: l3_total,
            items: 2
        })
    );
    assert_eq!(
        sizes.get(2),
        Some(&Size {
            bytes: l2 + l3_total,
            items: 3
        })
    );
    let l1_total = disk(&at("l1")) + disk(&at("l1/side")) + l2 + l3_total;
    assert_eq!(
        sizes.get(1),
        Some(&Size {
            bytes: l1_total,
            items: 5
        })
    );
    assert_eq!(
        sizes.first(),
        Some(&Size {
            bytes: disk(top.path()) + l1_total,
            items: 6
        })
    );
    assert_eq!(found.counted, start(&found));
}

#[test]
fn names_with_newlines_and_bad_utf8_are_kept_byte_for_byte() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let top = TempDir::new("names");
    let newline: &[u8] = b"new\nline";
    let bad: &[u8] = b"bad\xff\xfeutf8";
    fs::create_dir(top.path().join(OsStr::from_bytes(newline))).unwrap();
    fs::create_dir(top.path().join(OsStr::from_bytes(bad))).unwrap();
    let found = scanned(top.path());
    let mut kept = names(&found);
    kept.sort();
    assert_eq!(kept, [&b""[..], bad, newline]);
}

#[test]
fn a_folder_at_any_depth_can_be_watched() {
    let top = TempDir::new("watch");
    let at = |below: &str| top.path().join(below);
    make(&at("d1/d2/d3/d4/d5/file"), 5000);
    let (d1, d5) = (open(&at("d1")), open(&at("d1/d2/d3/d4/d5")));
    let ask = Ask {
        watch: vec![d1.as_fd(), d5.as_fd()],
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    // The folder itself is in its bytes, and not in its items.
    assert_eq!(
        watched_result(&found, 1),
        Some(Watched {
            size: Size {
                bytes: disk(&at("d1/d2/d3/d4/d5")) + disk(&at("d1/d2/d3/d4/d5/file")),
                items: 1
            },
            coverage: Coverage::Full
        })
    );
    let below_d1 = [
        "d1",
        "d1/d2",
        "d1/d2/d3",
        "d1/d2/d3/d4",
        "d1/d2/d3/d4/d5",
        "d1/d2/d3/d4/d5/file",
    ];
    assert_eq!(
        watched_result(&found, 0),
        Some(Watched {
            size: Size {
                bytes: below_d1.iter().map(|path| disk(&at(path))).sum(),
                items: 5
            },
            coverage: Coverage::Full
        })
    );
}

#[test]
fn watched_folders_inside_each_other_each_include_the_inner_one() {
    let top = TempDir::new("nested-watch");
    let at = |below: &str| top.path().join(below);
    make(&at("d2/d3/d4/file"), 5000);
    let (outer, inner) = (open(&at("d2")), open(&at("d2/d3/d4")));
    let ask = Ask {
        watch: vec![outer.as_fd(), inner.as_fd()],
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    let size = |index| {
        watched_result(&found, index)
            .map(|result| result.size)
            .unwrap_or_default()
    };
    let (outer, inner) = (size(0), size(1));
    assert_eq!(
        outer.bytes,
        disk(&at("d2")) + disk(&at("d2/d3")) + inner.bytes
    );
    assert_eq!((outer.items, inner.items), (3, 1));
}

#[test]
fn a_watched_folder_that_is_not_reached_says_so() {
    let top = TempDir::new("elsewhere-top");
    let elsewhere = TempDir::new("elsewhere");
    make(&top.path().join("a"), 10);
    let (outside, same) = (open(elsewhere.path()), open(top.path()));
    let ask = Ask {
        watch: vec![outside.as_fd(), same.as_fd(), same.as_fd()],
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(
        watched_result(&found, 0),
        Some(Watched {
            size: Size::default(),
            coverage: Coverage::NeverReached
        })
    );
    // The start can be watched too, and the same folder twice gives two results.
    let whole = Watched {
        size: start(&found),
        coverage: Coverage::Full,
    };
    assert_eq!(watched_result(&found, 1), Some(whole));
    assert_eq!(watched_result(&found, 2), Some(whole));
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test renames a folder inside its own TempDir, to show a skipped folder is matched by identity"
)]
#[test]
fn a_skipped_folder_is_matched_by_identity_and_not_counted() {
    let top = TempDir::new("skip");
    let at = |below: &str| top.path().join(below);
    make(&at("keep/a"), 100);
    make(&at("skipme/big"), 50_000);
    let handle = open(&at("skipme"));
    // The name the caller knew is gone: only the open folder says which one it is.
    fs::rename(at("skipme"), at("other-name")).unwrap();
    let ask = Ask {
        skip: vec![handle.as_fd()],
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(found.skipped, 1);
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()) + disk(&at("keep")) + disk(&at("keep/a")),
            items: 2
        }
    );
    assert!(!names(&found).contains(&b"other-name".to_vec()));
}

#[test]
fn a_skipped_folder_wins_over_a_watched_one() {
    let top = TempDir::new("skip-watch");
    make(&top.path().join("both/file"), 100);
    let both = open(&top.path().join("both"));
    let ask = Ask {
        watch: vec![both.as_fd()],
        skip: vec![both.as_fd()],
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(found.skipped, 1);
    assert_eq!(
        watched_result(&found, 0),
        Some(Watched {
            size: Size::default(),
            coverage: Coverage::NeverReached
        })
    );
}

#[test]
fn measuring_one_folder_again_gives_what_the_scan_kept_for_it() {
    let top = TempDir::new("again");
    make(&top.path().join("l1/l2/l3/l4/file"), 5000);
    make(&top.path().join("l1/side"), 100);
    let whole = scanned(top.path());
    let again = scanned(&top.path().join("l1"));
    assert_eq!(
        whole.folders.get(1).map(|folder| folder.size),
        Some(start(&again))
    );
    // The levels count from the folder that was opened.
    assert_eq!(names(&again), [&b""[..], b"l2", b"l3", b"l4"]);
}

#[test]
fn a_file_with_two_names_is_counted_at_the_first_so_a_later_measure_can_be_larger() {
    let top = TempDir::new("first-name");
    let at = |below: &str| top.path().join(below);
    make(&at("a/x"), 5000);
    fs::create_dir(at("b")).unwrap();
    fs::hard_link(at("a/x"), at("b/y")).unwrap();
    let file = disk(&at("a/x"));
    let (a, b) = (open(&at("a")), open(&at("b")));
    let ask = Ask {
        watch: vec![a.as_fd(), b.as_fd()],
        ..Ask::default()
    };
    let whole = scan_ask(top.path(), &ask);
    let in_whole = |index| {
        watched_result(&whole, index)
            .map(|result| result.size)
            .unwrap_or_default()
    };
    // Both names are items; the bytes are in whichever folder was reached first.
    assert_eq!((in_whole(0).items, in_whole(1).items), (1, 1));
    assert_eq!(
        in_whole(0).bytes + in_whole(1).bytes,
        disk(&at("a")) + disk(&at("b")) + file
    );
    assert_eq!(start(&whole).items, 4);
    // Measured alone, each folder holds the file, so the two together are larger by the file.
    let alone = start(&scanned(&at("a"))).bytes + start(&scanned(&at("b"))).bytes;
    assert_eq!(alone, in_whole(0).bytes + in_whole(1).bytes + file);
}
