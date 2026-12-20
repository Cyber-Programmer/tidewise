//! The scanner's tests. Each rule of decision 0023 and of WBS 9.1 has at least one.

use std::ffi::OsStr;
use std::fs;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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
fn asking_for_one_level_keeps_only_the_folders_directly_inside_with_the_same_sizes() {
    let top = TempDir::new("kept-one");
    let at = |below: &str| top.path().join(below);
    make(&at("l1/l2/l3/file"), 5000);
    make(&at("side/file"), 100);

    let whole = scanned(top.path());
    let one = scan_ask(
        top.path(),
        &Ask {
            keep_levels: 1,
            ..Ask::default()
        },
    );
    let mut kept = names(&one);
    kept.sort();
    assert_eq!(kept, [&b""[..], b"l1", b"side"]);
    assert!(one.folders.iter().all(|folder| folder.level <= 1));
    // What a kept folder holds does not depend on how many levels are kept.
    for kept in &one.folders {
        let same = whole
            .folders
            .iter()
            .find(|other| other.name == kept.name && other.level == kept.level);
        assert_eq!(same.map(|other| other.size), Some(kept.size));
    }
    assert_eq!(one.counted, whole.counted);
}

#[test]
fn names_with_newlines_and_bad_utf8_are_kept_byte_for_byte() {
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

// ---- stage c: failures, limits, Stop, progress ----

use std::os::unix::fs::PermissionsExt;

fn is_root() -> bool {
    fs::metadata("/proc/self").unwrap().uid() == 0
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn scan_hooked(
    path: &Path,
    ask: &Ask<'_>,
    hook: &mut dyn FnMut(Moment, &[u8]) -> Option<Errno>,
) -> Scan {
    let handle = open(path);
    scan_with(
        handle.as_fd(),
        ask,
        &AtomicBool::new(false),
        &mut |_| {},
        hook,
    )
    .unwrap()
}

fn coverage_of(found: &Scan, name: &[u8]) -> Option<Coverage> {
    found
        .folders
        .iter()
        .find(|folder| folder.name == name)
        .map(|folder| folder.coverage)
}

#[test]
fn what_an_error_means_is_decided_in_one_place() {
    assert_eq!(cause(Errno::ACCESS), Cause::Permission);
    assert_eq!(cause(Errno::PERM), Cause::Permission);
    assert_eq!(cause(Errno::IO), Cause::Io);
    assert_eq!(cause(Errno::NOENT), Cause::Gone);
    for other in [Errno::MFILE, Errno::NOMEM, Errno::STALE, Errno::NFILE] {
        assert_eq!(cause(other), Cause::Other, "{other}");
    }
}

#[test]
fn a_folder_that_cannot_be_opened_is_counted_and_its_path_kept() {
    if is_root() {
        return;
    }
    let top = TempDir::new("closed");
    let closed = top.path().join("closed");
    make(&closed.join("hidden"), 100);
    make(&top.path().join("ok"), 100);
    mode(&closed, 0o000);
    let found = scanned(top.path());
    mode(&closed, 0o700);
    assert_eq!(found.unreadable, 1);
    assert_eq!(
        found.unreadable_list,
        [Unreadable {
            path: b"closed".to_vec(),
            why: Why::Permission
        }]
    );
    // The closed folder itself is counted, what is inside it cannot be.
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()) + disk(&closed) + disk(&top.path().join("ok")),
            items: 2
        }
    );
    assert_eq!(coverage_of(&found, b""), Some(Coverage::Partial));
    // An unreadable folder is expected: it does not make the scan incomplete.
    assert!(found.complete());
}

#[test]
fn the_paths_of_unreadable_folders_are_capped_but_every_one_is_counted() {
    if is_root() {
        return;
    }
    let top = TempDir::new("many-closed");
    for number in 0..5 {
        let folder = top.path().join(format!("closed{number}"));
        fs::create_dir(&folder).unwrap();
        mode(&folder, 0o000);
    }
    let ask = Ask {
        limits: Limits {
            unreadable_paths: 2,
            ..Limits::default()
        },
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    for number in 0..5 {
        mode(&top.path().join(format!("closed{number}")), 0o700);
    }
    assert_eq!((found.unreadable, found.unreadable_list.len()), (5, 2));
}

#[test]
fn a_folder_that_can_be_listed_but_not_looked_into_is_unreadable() {
    if is_root() {
        return;
    }
    let top = TempDir::new("listed-only");
    let folder = top.path().join("listed");
    make(&folder.join("file"), 100);
    // Read but no search permission: its names can be read, nothing about them can be looked at.
    mode(&folder, 0o444);
    let found = scanned(top.path());
    mode(&folder, 0o700);
    assert_eq!(found.unreadable, 1);
    assert_eq!(
        found.unreadable_list,
        [Unreadable {
            path: b"listed".to_vec(),
            why: Why::Permission
        }]
    );
    assert_eq!(start(&found).items, 1);
    assert_eq!(coverage_of(&found, b"listed"), Some(Coverage::Partial));
}

#[test]
fn the_path_of_an_unreadable_folder_keeps_odd_names_byte_for_byte() {
    if is_root() {
        return;
    }
    let top = TempDir::new("odd-path");
    let outer = top.path().join(OsStr::from_bytes(b"a\nb"));
    let inner = outer.join(OsStr::from_bytes(b"\xff"));
    fs::create_dir_all(&inner).unwrap();
    mode(&inner, 0o000);
    let found = scanned(top.path());
    mode(&inner, 0o700);
    assert_eq!(
        found.unreadable_list,
        [Unreadable {
            path: b"a\nb/\xff".to_vec(),
            why: Why::Permission
        }]
    );
}

#[test]
fn something_wrong_deep_inside_makes_every_folder_above_it_partial() {
    if is_root() {
        return;
    }
    let top = TempDir::new("partial");
    let closed = top.path().join("l1/l2/closed");
    fs::create_dir_all(&closed).unwrap();
    make(&top.path().join("other/x"), 10);
    mode(&closed, 0o000);
    let found = scanned(top.path());
    mode(&closed, 0o700);
    let coverage = |name: &[u8]| coverage_of(&found, name);
    assert_eq!(coverage(b"l1"), Some(Coverage::Partial));
    assert_eq!(coverage(b"l2"), Some(Coverage::Partial));
    assert_eq!(coverage(b""), Some(Coverage::Partial));
    assert_eq!(coverage(b"other"), Some(Coverage::Full));
}

#[test]
fn a_watched_folder_that_cannot_be_opened_is_partial_and_not_unreached() {
    if is_root() {
        return;
    }
    let top = TempDir::new("watched-closed");
    let closed = top.path().join("closed");
    make(&closed.join("hidden"), 100);
    let handle = open(&closed);
    mode(&closed, 0o000);
    let ask = Ask {
        watch: vec![handle.as_fd()],
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    mode(&closed, 0o700);
    assert_eq!(
        watched_result(&found, 0),
        Some(Watched {
            size: Size {
                bytes: disk(&closed),
                items: 0
            },
            coverage: Coverage::Partial
        })
    );
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test takes a folder away in the middle of a scan, inside its own TempDir"
)]
#[test]
fn a_folder_that_vanishes_is_counted_apart_and_is_not_an_error() {
    let top = TempDir::new("vanish-folder");
    let gone = top.path().join("gone");
    fs::create_dir(&gone).unwrap();
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        if moment == Moment::Opening && name == b"gone" {
            fs::remove_dir(&gone).unwrap();
        }
        None
    });
    assert_eq!((found.vanished_folders, found.vanished_files), (1, 0));
    assert_eq!(
        (found.unreadable, found.io_errors, found.other_errors),
        (0, 0, 0)
    );
    assert!(found.complete());
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test takes a file away in the middle of a scan, inside its own TempDir"
)]
#[test]
fn a_file_that_vanishes_is_counted_apart_from_a_folder() {
    let top = TempDir::new("vanish-file");
    make(&top.path().join("f"), 10);
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        if moment == Moment::Listed && name == b"f" {
            fs::remove_file(top.path().join("f")).unwrap();
        }
        None
    });
    assert_eq!((found.vanished_files, found.vanished_folders), (1, 0));
    assert_eq!(start(&found).items, 0);
    assert!(found.complete());
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test swaps a folder for a link in the middle of a scan, inside its own TempDir"
)]
#[test]
fn a_folder_swapped_for_a_link_mid_scan_is_not_followed() {
    let top = TempDir::new("swap-link");
    let outside = TempDir::new("swap-outside");
    make(&outside.path().join("big"), 200_000);
    let swap = top.path().join("swap");
    make(&swap.join("inside"), 10);
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        if moment == Moment::Opening && name == b"swap" {
            fs::remove_file(swap.join("inside")).unwrap();
            fs::remove_dir(&swap).unwrap();
            symlink(outside.path(), &swap).unwrap();
        }
        None
    });
    assert_eq!(found.changed, 1);
    assert!(found.counted.bytes < 100_000, "{}", found.counted.bytes);
    assert_eq!(coverage_of(&found, b""), Some(Coverage::Partial));
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test replaces a folder by another one in the middle of a scan, inside its own TempDir"
)]
#[test]
fn a_folder_replaced_by_another_folder_mid_scan_is_not_entered() {
    let top = TempDir::new("swap-folder");
    let swap = top.path().join("swap");
    fs::create_dir(&swap).unwrap();
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        if moment == Moment::Opening && name == b"swap" {
            fs::rename(&swap, top.path().join("moved")).unwrap();
            make(&swap.join("newcomer"), 100_000);
        }
        None
    });
    assert_eq!(found.changed, 1);
    assert!(found.counted.bytes < 100_000, "{}", found.counted.bytes);
}

#[test]
fn eio_is_counted_apart_and_makes_the_scan_incomplete() {
    let top = TempDir::new("eio");
    make(&top.path().join("a"), 10);
    make(&top.path().join("b/c"), 10);
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        (moment == Moment::Listed && name == b"a").then_some(Errno::IO)
    });
    assert_eq!((found.io_errors, found.other_errors), (1, 0));
    assert!(!found.complete());
    assert_eq!(coverage_of(&found, b""), Some(Coverage::Partial));
    // A folder that cannot be opened for EIO is in the unreadable list too.
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        (moment == Moment::Opening && name == b"b").then_some(Errno::IO)
    });
    assert_eq!(found.io_errors, 1);
    assert_eq!(
        found.unreadable_list,
        [Unreadable {
            path: b"b".to_vec(),
            why: Why::Io
        }]
    );
    assert!(!found.complete());
}

#[test]
fn an_unexpected_error_is_counted_apart_and_makes_the_scan_incomplete() {
    let top = TempDir::new("other");
    make(&top.path().join("b/c"), 10);
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        (moment == Moment::Opening && name == b"b").then_some(Errno::MFILE)
    });
    assert_eq!((found.other_errors, found.io_errors), (1, 0));
    assert_eq!(
        found.unreadable_list,
        [Unreadable {
            path: b"b".to_vec(),
            why: Why::Other
        }]
    );
    assert!(!found.complete());
}

#[test]
fn a_mount_crossed_while_opening_is_another_mount_and_not_an_error() {
    let top = TempDir::new("xdev");
    make(&top.path().join("b/c"), 10);
    let found = scan_hooked(top.path(), &Ask::default(), &mut |moment, name| {
        (moment == Moment::Opening && name == b"b").then_some(Errno::XDEV)
    });
    assert_eq!(
        (found.other_mounts, found.other_errors, found.unreadable),
        (1, 0, 0)
    );
    assert!(found.complete());
}

#[test]
fn the_depth_limit_leaves_deeper_folders_unentered_and_says_so() {
    let top = TempDir::new("depth");
    make(&top.path().join("a/b/c/file"), 100);
    let ask = Ask {
        limits: Limits {
            depth: 2,
            ..Limits::default()
        },
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    // a and b are entered; c is counted as an entry, and its file is not seen.
    assert_eq!(start(&found).items, 3);
    assert_eq!(found.ended, Ended::Limit(Limit::Depth));
    assert!(!found.complete());
    assert_eq!(coverage_of(&found, b"b"), Some(Coverage::Partial));
}

#[test]
fn the_entry_limit_stops_the_walk_and_exactly_that_many_is_not_a_limit() {
    let top = TempDir::new("entries");
    for number in 0..10 {
        make(&top.path().join(number.to_string()), 10);
    }
    let with = |entries| Ask {
        limits: Limits {
            entries,
            ..Limits::default()
        },
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &with(4));
    assert_eq!((found.looked, start(&found).items), (4, 4));
    assert_eq!(found.ended, Ended::Limit(Limit::Entries));
    assert_eq!(scan_ask(top.path(), &with(10)).ended, Ended::Whole);
}

#[test]
fn the_kept_folder_limit_keeps_the_sizes_right() {
    let top = TempDir::new("kept-limit");
    for number in 0..5 {
        make(&top.path().join(format!("f{number}/file")), 100);
    }
    let ask = Ask {
        limits: Limits {
            kept_folders: 3,
            ..Limits::default()
        },
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(found.folders.len(), 3);
    assert_eq!(found.ended, Ended::Limit(Limit::KeptFolders));
    assert!(!found.complete());
    let each = disk(&top.path().join("f0")) + disk(&top.path().join("f0/file"));
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()) + 5 * each,
            items: 10
        }
    );
    assert_eq!(found.counted, start(&found));
}

#[test]
fn stop_before_the_first_entry_looks_at_nothing() {
    let top = TempDir::new("stop-first");
    make(&top.path().join("a"), 100);
    let handle = open(top.path());
    let found = scan(
        handle.as_fd(),
        &Ask::default(),
        &AtomicBool::new(true),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((found.ended, found.looked), (Ended::Stopped, 0));
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()),
            items: 0
        }
    );
    assert!(!found.complete());
}

/// A chain of six folders, each with two files, so that a cut lands deep inside.
fn chain(top: &Path) {
    let mut folder = top.to_path_buf();
    for level in 1..=6 {
        folder = folder.join(format!("d{level}"));
        make(&folder.join("one"), 3000);
        make(&folder.join("two"), 3000);
    }
}

/// After a cut, the numbers must still add up: the start holds all that was counted and every kept folder holds the
/// one below it and its own blocks.
fn assert_cut_adds_up(top: &Path, found: &Scan) {
    assert_eq!(start(found), found.counted);
    assert!(
        found.folders.len() >= 4,
        "the cut was not deep: {}",
        found.folders.len()
    );
    let mut path_of = vec![top.to_path_buf()];
    for folder in found.folders.iter().skip(1) {
        let parent = folder.parent.unwrap();
        let path = path_of[parent].join(std::ffi::OsStr::from_bytes(&folder.name));
        path_of.push(path);
        let above = &found.folders[parent];
        assert!(
            above.size.bytes >= folder.size.bytes + disk(&path_of[parent]),
            "{:?} does not hold {:?}",
            above.name,
            folder.name
        );
        assert!(above.size.items > folder.size.items);
    }
    // A folder can be read to its end just before the cut, so not every folder is partial. The start is, and a folder
    // with a partial folder inside is a lower bound too.
    assert_eq!(coverage_of(found, b""), Some(Coverage::Partial));
    for folder in found.folders.iter().skip(1) {
        if folder.coverage == Coverage::Partial {
            let parent = folder.parent.and_then(|index| found.folders.get(index));
            assert_eq!(parent.map(|above| above.coverage), Some(Coverage::Partial));
        }
    }
}

#[test]
fn stop_deep_inside_a_tree_still_adds_up_every_folder_above() {
    let top = TempDir::new("stop-deep");
    chain(top.path());
    let stop = AtomicBool::new(false);
    let level3 = open(&top.path().join("d1/d2/d3"));
    let ask = Ask {
        progress_every: 1,
        watch: vec![level3.as_fd()],
        ..Ask::default()
    };
    let handle = open(top.path());
    let found = scan(handle.as_fd(), &ask, &stop, &mut |progress| {
        if progress.entries >= 14 {
            stop.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert_eq!((found.ended, found.looked), (Ended::Stopped, 14));
    assert_cut_adds_up(top.path(), &found);
    // A watched folder that was open when the scan stopped is partial and has its share.
    let kept = found
        .folders
        .iter()
        .find(|folder| folder.level == 3)
        .unwrap();
    assert_eq!(
        watched_result(&found, 0),
        Some(Watched {
            size: kept.size,
            coverage: Coverage::Partial
        })
    );
}

#[test]
fn the_entry_limit_deep_inside_a_tree_adds_up_every_folder_above_too() {
    let top = TempDir::new("limit-deep");
    chain(top.path());
    let ask = Ask {
        limits: Limits {
            entries: 14,
            ..Limits::default()
        },
        ..Ask::default()
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(
        (found.ended, found.looked),
        (Ended::Limit(Limit::Entries), 14)
    );
    assert_cut_adds_up(top.path(), &found);
}

#[test]
fn progress_comes_every_so_many_entries_and_only_grows() {
    let top = TempDir::new("progress");
    for number in 0..25 {
        make(&top.path().join(number.to_string()), 100);
    }
    let ask = Ask {
        progress_every: 10,
        ..Ask::default()
    };
    let handle = open(top.path());
    let mut seen = Vec::new();
    scan(
        handle.as_fd(),
        &ask,
        &AtomicBool::new(false),
        &mut |progress| seen.push(progress),
    )
    .unwrap();
    let entries: Vec<_> = seen.iter().map(|progress| progress.entries).collect();
    assert_eq!(entries, [10, 20]);
    assert!(seen.iter().all(|progress| progress.bytes > 0));
    assert!(seen.windows(2).all(|pair| pair[0].bytes <= pair[1].bytes));
}

// ---- ignored: need a mount namespace, or the whole disk ----

/// The test binary, run again in a mount namespace of its own, where a bind mount can be made.
#[test]
#[ignore = "needs unprivileged user namespaces; run with: cargo test -p tidewise-scan a_bind_mount -- --ignored"]
#[expect(
    clippy::disallowed_methods,
    reason = "a test starts unshare and mount inside its own namespace to make a bind mount"
)]
fn a_bind_mount_of_the_same_file_system_is_another_mount_and_counted_once() {
    const INSIDE: &str = "TIDEWISE_SCAN_BIND_TEST";
    let name = "tests::a_bind_mount_of_the_same_file_system_is_another_mount_and_counted_once";
    if std::env::var_os(INSIDE).is_none() {
        let status = std::process::Command::new("/usr/bin/unshare")
            .args(["--user", "--map-root-user", "--mount"])
            .arg(std::env::current_exe().unwrap())
            .args([name, "--exact", "--ignored", "--nocapture"])
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let top = TempDir::new("bind");
    let at = |below: &str| top.path().join(below);
    make(&at("precious/photo"), 100_000);
    fs::create_dir(at("mounted")).unwrap();
    let mounted = std::process::Command::new("/usr/bin/mount")
        .arg("--bind")
        .arg(at("precious"))
        .arg(at("mounted"))
        .status()
        .unwrap();
    assert!(mounted.success());
    let found = scanned(top.path());
    // `precious` and its photo are counted once; the bind mount is another mount and is not entered.
    assert_eq!(found.other_mounts, 1);
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()) + disk(&at("precious")) + disk(&at("precious/photo")),
            items: 2
        }
    );
    assert!(found.complete());
}

/// A number from a line like `VmHWM:   5864 kB` or `Pss:   808 kB`, in KiB.
fn kib(file: &str, key: &str) -> u64 {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse().ok())
        .unwrap_or(0)
}

/// Scans `/` of this machine and prints counts, time and memory only, no names. Compare with decision 0023 (item 1:
/// 2,762,200 entries, 3.5 to 4 s warm, with `/boot` counted too, which is another mount and not scanned here).
#[test]
#[ignore = "scans the whole disk; run with: cargo test --release -p tidewise-scan whole_disk -- --ignored --nocapture"]
fn whole_disk_of_this_machine_counts_and_times() {
    let before = kib("/proc/self/smaps_rollup", "Pss:");
    let begun = std::time::Instant::now();
    let found = scanned(Path::new("/"));
    let seconds = begun.elapsed().as_secs_f64();
    println!(
        "scan of /: {seconds:.2} s, mount ID {}, ended {:?}, complete {}",
        match found.mount_id {
            MountId::Unique(_) => "unique",
            MountId::Plain(_) => "plain",
        },
        found.ended,
        found.complete()
    );
    println!(
        "entries looked {}, counted items {}, bytes {}, kept folders {}",
        found.looked,
        found.counted.items,
        found.counted.bytes,
        found.folders.len()
    );
    println!(
        "other mounts {}, skipped {}, changed {}, unreadable {} (paths kept {}), vanished folders {}, files {}, EIO {}, other errors {}",
        found.other_mounts,
        found.skipped,
        found.changed,
        found.unreadable,
        found.unreadable_list.len(),
        found.vanished_folders,
        found.vanished_files,
        found.io_errors,
        found.other_errors
    );
    println!(
        "memory KiB: PSS before {before}, after {}, peak RSS {}",
        kib("/proc/self/smaps_rollup", "Pss:"),
        kib("/proc/self/status", "VmHWM:")
    );
    assert_eq!(start(&found), found.counted);
}

// ---- WBS 9.11: a known mount point is never looked at ----

fn mount_points(paths: &[&[u8]]) -> Ask<'static> {
    Ask {
        mount_points: paths.iter().map(|path| path.to_vec()).collect(),
        ..Ask::default()
    }
}

/// The scan, and every name that was about to be looked at.
fn looked_at(path: &Path, ask: &Ask<'_>) -> (Scan, Vec<Vec<u8>>) {
    let handle = open(path);
    let mut names = Vec::new();
    let found = scan_with(
        handle.as_fd(),
        ask,
        &AtomicBool::new(false),
        &mut |_| {},
        &mut |moment, name| {
            if moment == Moment::Listed {
                names.push(name.to_vec());
            }
            None
        },
    )
    .unwrap();
    names.sort();
    (found, names)
}

#[test]
fn a_mount_point_is_counted_as_another_mount_and_never_looked_at() {
    let top = TempDir::new("mounts");
    fs::create_dir_all(top.path().join("dead/inside")).unwrap();
    make(&top.path().join("file"), 5000);
    let (found, names) = looked_at(top.path(), &mount_points(&[b"dead"]));
    assert_eq!(names, [b"file".to_vec()]);
    assert_eq!(found.other_mounts, 1);
    assert_eq!(
        found.looked, 2,
        "a listed name counts for the limit as before"
    );
    assert_eq!(
        start(&found),
        Size {
            bytes: disk(top.path()) + disk(&top.path().join("file")),
            items: 1
        }
    );
    assert!(found.complete());
}

#[test]
fn nested_mount_points_are_skipped_where_they_are() {
    let top = TempDir::new("nested-mounts");
    fs::create_dir_all(top.path().join("a/b/c")).unwrap();
    fs::create_dir_all(top.path().join("a/d/deeper")).unwrap();
    fs::create_dir_all(top.path().join("c")).unwrap();
    let (found, names) = looked_at(top.path(), &mount_points(&[b"a/b/c", b"a/d"]));
    assert_eq!(names, [b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
    // `a/b/c` and `a/d`. The `c` at the top is an ordinary folder with the same name.
    assert_eq!(found.other_mounts, 2);
    assert_eq!(start(&found).items, 3);
}

#[test]
fn a_mount_point_below_another_one_changes_nothing() {
    let top = TempDir::new("stacked-mounts");
    fs::create_dir_all(top.path().join("a/b/c")).unwrap();
    let (found, names) = looked_at(top.path(), &mount_points(&[b"a/b/c", b"a/b"]));
    assert_eq!(names, [b"a".to_vec()]);
    assert_eq!(found.other_mounts, 1);
}

#[test]
fn a_mounted_file_is_skipped_too() {
    let top = TempDir::new("mounted-file");
    make(&top.path().join("hosts"), 5000);
    let (found, names) = looked_at(top.path(), &mount_points(&[b"hosts"]));
    assert!(names.is_empty());
    assert_eq!(found.other_mounts, 1);
    assert_eq!(start(&found).items, 0);
}

#[test]
fn a_name_that_only_starts_the_same_is_not_a_mount_point() {
    let top = TempDir::new("prefix-mounts");
    fs::create_dir_all(top.path().join("net/x")).unwrap();
    fs::create_dir_all(top.path().join("network/x")).unwrap();
    fs::create_dir_all(top.path().join("ne")).unwrap();
    let (found, names) = looked_at(top.path(), &mount_points(&[b"net/x"]));
    assert_eq!(
        names,
        [
            b"ne".to_vec(),
            b"net".to_vec(),
            b"network".to_vec(),
            b"x".to_vec()
        ],
        "only net/x is left alone, network/x is looked at"
    );
    assert_eq!(found.other_mounts, 1);
}

#[test]
fn mount_points_with_names_that_are_not_text_are_matched_byte_for_byte() {
    let top = TempDir::new("bytes-mounts");
    let folder = top.path().join(OsStr::from_bytes(b"d\xff"));
    fs::create_dir_all(folder.join(OsStr::from_bytes(b"m\xfe\n"))).unwrap();
    let (found, names) = looked_at(top.path(), &mount_points(&[b"d\xff/m\xfe\n"]));
    assert_eq!(names, [b"d\xff".to_vec()]);
    assert_eq!(found.other_mounts, 1);
}

#[test]
fn odd_mount_paths_are_cleaned_and_one_that_goes_up_is_ignored() {
    let top = TempDir::new("odd-mounts");
    fs::create_dir_all(top.path().join("a/b")).unwrap();
    fs::create_dir_all(top.path().join("c")).unwrap();
    let ask = mount_points(&[b"", b"/", b".", b"/a//./b/", b"a/../c"]);
    let (found, names) = looked_at(top.path(), &ask);
    assert_eq!(names, [b"a".to_vec(), b"c".to_vec()]);
    assert_eq!(found.other_mounts, 1);
}

/// A folder that can be listed and not searched: any look at a name in it fails.
#[test]
fn a_mount_point_needs_no_right_to_look_at_it() {
    if is_root() {
        return;
    }
    let top = TempDir::new("unsearchable-mounts");
    let locked = top.path().join("locked");
    fs::create_dir_all(locked.join("m")).unwrap();
    mode(&locked, 0o444);
    let found = scan_ask(top.path(), &mount_points(&[b"locked/m"]));
    mode(&locked, 0o755);
    assert_eq!((found.unreadable, found.other_mounts), (0, 1));
}

#[test]
fn the_heartbeat_moves_before_every_step_of_the_walk() {
    let top = TempDir::new("beat");
    fs::create_dir(top.path().join("s")).unwrap();
    make(&top.path().join("a"), 1);
    make(&top.path().join("b"), 1);
    let beat = AtomicU64::new(0);
    let ask = Ask {
        beat: Some(&beat),
        ..Ask::default()
    };
    let handle = open(top.path());
    let mut seen = Vec::new();
    scan_with(
        handle.as_fd(),
        &ask,
        &AtomicBool::new(false),
        &mut |_| {},
        &mut |moment, _| {
            if moment == Moment::Listed {
                seen.push(beat.load(Ordering::Relaxed));
            }
            None
        },
    )
    .unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen.first().is_some_and(|first| *first > 0), "{seen:?}");
    assert!(seen.windows(2).all(|pair| pair[0] < pair[1]), "{seen:?}");
    // The start: ".", "..", three names and the end. `s`: ".", ".." and the end.
    assert_eq!(beat.load(Ordering::Relaxed), 9);
}

// ---- Largest files (WBS 9.5, decision 0023) ----

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 86_400;

/// Sets the last change of `path` to `days` days before `NOW` (negative: in the future).
fn changed_days_ago(path: &Path, days: i64) {
    let seconds = NOW - days * DAY;
    let time =
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(seconds).unwrap());
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn big(path: &Path, blocks: usize, days: i64) {
    make(path, blocks * 4096);
    changed_days_ago(path, days);
}

fn asking_largest<'a>(
    within: Option<usize>,
    leave_out: Vec<std::os::fd::BorrowedFd<'a>>,
) -> Ask<'a> {
    Ask {
        largest: Some(LargestAsk {
            now: NOW,
            within,
            leave_out,
        }),
        ..Ask::default()
    }
}

fn listed(found: &Scan, group: Group, age: Age) -> Vec<&BigFile> {
    found
        .largest
        .files
        .iter()
        .filter(|file| file.group == group && file.age == age)
        .collect()
}

fn paths(found: &Scan) -> Vec<Vec<u8>> {
    let mut all: Vec<Vec<u8>> = found
        .largest
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    all.sort();
    all
}

#[test]
fn nothing_is_kept_when_the_caller_did_not_ask() {
    let top = TempDir::new("largest-off");
    big(&top.path().join("a.mp4"), 3, 1);
    let found = scanned(top.path());
    assert!(found.largest.files.is_empty());
    assert_eq!(found.largest.paths_built, 0);
}

#[test]
fn a_list_keeps_the_fifty_largest_and_drops_the_smallest() {
    let top = TempDir::new("largest-fifty");
    for number in 1..=51 {
        big(&top.path().join(format!("v{number}.mp4")), number, 1);
    }
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    let videos = listed(&found, Group::Videos, Age::Recent);
    assert_eq!(videos.len(), MOST_PER_LIST);
    let smallest = videos.iter().map(|file| file.bytes).min().unwrap();
    assert_eq!(smallest, disk(&top.path().join("v2.mp4")));
    assert!(!paths(&found).contains(&b"v1.mp4".to_vec()));
}

#[test]
fn every_group_and_age_list_is_exact_against_a_plain_sort() {
    let top = TempDir::new("largest-exact");
    let mut reference: Vec<(Group, Age, u64)> = Vec::new();
    for number in 0..420usize {
        let (extension, group) = if number % 2 == 0 {
            ("mp4", Group::Videos)
        } else {
            ("mp3", Group::Music)
        };
        let (days, age) = match (number / 2) % 3 {
            0 => (10, Age::Recent),
            1 => (200, Age::Middle),
            _ => (400, Age::Old),
        };
        let path = top
            .path()
            .join(format!("d{}/f{number}.{extension}", number % 5));
        big(&path, 1 + number * 37 % 97, days);
        reference.push((group, age, disk(&path)));
    }
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    for group in [Group::Videos, Group::Music] {
        for age in Age::ALL {
            let mut expected: Vec<u64> = reference
                .iter()
                .filter(|(g, a, _)| *g == group && *a == age)
                .map(|(_, _, bytes)| *bytes)
                .collect();
            expected.sort_unstable_by(|a, b| b.cmp(a));
            expected.truncate(MOST_PER_LIST);
            let mut got: Vec<u64> = listed(&found, group, age)
                .iter()
                .map(|file| file.bytes)
                .collect();
            got.sort_unstable_by(|a, b| b.cmp(a));
            assert_eq!(got, expected, "{group:?} {age:?}");
        }
    }
}

#[test]
fn ages_split_at_183_and_365_days_and_the_future_is_recent() {
    let top = TempDir::new("largest-ages");
    for (name, days) in [
        ("d182.txt", 182),
        ("d183.txt", 183),
        ("d364.txt", 364),
        ("d365.txt", 365),
        ("future.txt", -30),
    ] {
        big(&top.path().join(name), 1, days);
    }
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    let age_of = |name: &str| {
        found
            .largest
            .files
            .iter()
            .find(|file| file.path == name.as_bytes())
            .map(|file| file.age)
    };
    assert_eq!(age_of("d182.txt"), Some(Age::Recent));
    assert_eq!(age_of("d183.txt"), Some(Age::Middle));
    assert_eq!(age_of("d364.txt"), Some(Age::Middle));
    assert_eq!(age_of("d365.txt"), Some(Age::Old));
    assert_eq!(age_of("future.txt"), Some(Age::Recent));
}

#[test]
fn a_path_is_built_only_for_a_file_that_enters_a_list() {
    let top = TempDir::new("largest-paths");
    // 200 files of one size: the first 50 enter, the other 150 tie with the smallest and stay out.
    for number in 0..200 {
        big(&top.path().join(format!("same{number}.mp4")), 2, 1);
    }
    // Empty files take no space and are never listed.
    for number in 0..20 {
        make(&top.path().join(format!("empty{number}.mp4")), 0);
    }
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    assert_eq!(found.largest.files.len(), MOST_PER_LIST);
    assert_eq!(found.largest.paths_built, 50);
}

#[test]
fn a_file_with_two_names_is_listed_once_and_says_so() {
    let top = TempDir::new("largest-twins");
    big(&top.path().join("one.iso"), 5, 1);
    fs::hard_link(top.path().join("one.iso"), top.path().join("two.iso")).unwrap();
    big(&top.path().join("alone.iso"), 4, 1);
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    let files = listed(&found, Group::Archives, Age::Recent);
    assert_eq!(files.len(), 2);
    let twin = files
        .iter()
        .find(|file| file.bytes == disk(&top.path().join("one.iso")))
        .unwrap();
    assert!(twin.other_names);
    assert!(files.iter().filter(|file| !file.other_names).count() == 1);
}

#[test]
fn links_and_folders_are_never_listed() {
    let top = TempDir::new("largest-links");
    let outside = TempDir::new("largest-outside");
    big(&outside.path().join("huge.mkv"), 50, 1);
    fs::create_dir(top.path().join("inner")).unwrap();
    symlink(outside.path().join("huge.mkv"), top.path().join("link.mkv")).unwrap();
    symlink(outside.path(), top.path().join("folderlink")).unwrap();
    big(&top.path().join("real.mkv"), 2, 1);
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    assert_eq!(paths(&found), vec![b"real.mkv".to_vec()]);
}

#[test]
fn names_with_newlines_and_bad_utf8_are_kept_in_the_path_byte_for_byte() {
    let top = TempDir::new("largest-names");
    let odd = OsStr::from_bytes(b"d\xffir/a\nb\xfe.mp4");
    big(&top.path().join(odd), 1, 1);
    let found = scan_ask(top.path(), &asking_largest(None, Vec::new()));
    assert_eq!(paths(&found), vec![b"d\xffir/a\nb\xfe.mp4".to_vec()]);
}

#[test]
fn only_files_below_the_watched_folder_are_listed_when_asked_to_stay_within() {
    let top = TempDir::new("largest-within");
    big(&top.path().join("home/in.mp4"), 1, 1);
    big(&top.path().join("elsewhere/out.mp4"), 9, 1);
    let home = open(&top.path().join("home"));
    let ask = Ask {
        watch: vec![home.as_fd()],
        ..asking_largest(Some(0), Vec::new())
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(paths(&found), vec![b"home/in.mp4".to_vec()]);
}

#[test]
fn the_start_itself_can_be_the_watched_folder() {
    let top = TempDir::new("largest-start-home");
    big(&top.path().join("a.mp4"), 1, 1);
    big(&top.path().join("sub/b.mp4"), 2, 1);
    let start_again = open(top.path());
    let ask = Ask {
        watch: vec![start_again.as_fd()],
        ..asking_largest(Some(0), Vec::new())
    };
    let found = scan_ask(top.path(), &ask);
    assert_eq!(
        paths(&found),
        vec![b"a.mp4".to_vec(), b"sub/b.mp4".to_vec()]
    );
}

#[test]
fn a_watched_folder_that_is_never_met_lists_nothing() {
    let top = TempDir::new("largest-no-home");
    let other = TempDir::new("largest-other-home");
    big(&top.path().join("a.mp4"), 1, 1);
    let home = open(other.path());
    let ask = Ask {
        watch: vec![home.as_fd()],
        ..asking_largest(Some(0), Vec::new())
    };
    let found = scan_ask(top.path(), &ask);
    assert!(found.largest.files.is_empty());
}

#[test]
fn files_in_a_left_out_folder_are_not_listed_but_still_counted() {
    let top = TempDir::new("largest-trash");
    big(&top.path().join("keep.mp4"), 1, 1);
    big(&top.path().join("trash/files/deep/gone.mp4"), 8, 1);
    let trash = open(&top.path().join("trash"));
    let found = scan_ask(top.path(), &asking_largest(None, vec![trash.as_fd()]));
    assert_eq!(paths(&found), vec![b"keep.mp4".to_vec()]);
    let plain = scanned(top.path());
    assert_eq!(found.counted, plain.counted);
}

#[test]
fn a_stopped_scan_keeps_the_files_it_saw() {
    let top = TempDir::new("largest-stop");
    for number in 0..30 {
        big(&top.path().join(format!("f{number}.mp4")), 1 + number, 1);
    }
    let stop = AtomicBool::new(false);
    let handle = open(top.path());
    let found = scan(
        handle.as_fd(),
        &Ask {
            progress_every: 10,
            ..asking_largest(None, Vec::new())
        },
        &stop,
        &mut |seen| {
            if seen.entries >= 10 {
                stop.store(true, Ordering::Relaxed);
            }
        },
    )
    .unwrap();
    assert_eq!(found.ended, Ended::Stopped);
    assert!(!found.largest.files.is_empty());
    assert!(found.largest.files.len() < 30);
}

#[test]
fn merging_lists_keeps_the_fifty_largest_of_each_group_and_age() {
    let file = |bytes: u64, group: Group| BigFile {
        path: bytes.to_string().into_bytes(),
        bytes,
        changed: NOW,
        other_names: false,
        group,
        age: Age::Recent,
    };
    let first: Vec<BigFile> = (1..=40).map(|n| file(n * 10, Group::Videos)).collect();
    let second: Vec<BigFile> = (1..=40)
        .map(|n| file(n * 10 + 5, Group::Videos))
        .chain([file(7, Group::Music)])
        .collect();
    let merged = merge_largest([first, second]);
    let videos: Vec<u64> = {
        let mut sizes: Vec<u64> = merged
            .iter()
            .filter(|f| f.group == Group::Videos)
            .map(|f| f.bytes)
            .collect();
        sizes.sort_unstable();
        sizes
    };
    assert_eq!(videos.len(), MOST_PER_LIST);
    assert_eq!(videos.first(), Some(&160)); // the 30 smallest of 80 (10, 15 ... 155) are gone
    assert!(merged.iter().any(|f| f.group == Group::Music));
}
