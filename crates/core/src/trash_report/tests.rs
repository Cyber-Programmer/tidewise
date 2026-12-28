use std::path::{Path, PathBuf};

use tidewise_scan::{BigFile, Coverage, Ended, Folder, MountId, Refused, Scan, Size};

use super::*;
use crate::drive_groups::{DriveGroups, Group};
use crate::drive_scan::MountReport;
use crate::folder_known::known_children;
use crate::mountinfo::{Mount, MountDetails};

fn folder(name: &str, parent: Option<usize>, level: usize, bytes: u64, items: u64) -> Folder {
    Folder {
        name: name.as_bytes().to_vec(),
        parent,
        level,
        size: Size { bytes, items },
        coverage: Coverage::Full,
    }
}

fn scan(folders: Vec<Folder>) -> Scan {
    let counted = folders.first().map(|top| top.size).unwrap_or_default();
    Scan {
        mount_id: MountId::Unique(1),
        folders,
        watched: Vec::new(),
        counted,
        looked: 0,
        ended: Ended::Whole,
        other_mounts: 0,
        skipped: 0,
        changed: 0,
        vanished_folders: 0,
        vanished_files: 0,
        io_errors: 0,
        other_errors: 0,
        unreadable: 0,
        unreadable_list: Vec::new(),
        largest: Default::default(),
    }
}

fn mounted(point: &str) -> MountDetails {
    MountDetails {
        mount: Mount {
            point: point.into(),
            fstype: "ext4".into(),
            source: "/dev/sda2".into(),
        },
        id: 1,
        parent_id: 0,
        device: (8, 2),
        root: "/".into(),
    }
}

fn big(path: &str, bytes: u64) -> BigFile {
    BigFile {
        path: path.as_bytes().to_vec(),
        bytes,
        changed: 0,
        other_names: false,
        group: tidewise_scan::Group::Other,
        age: tidewise_scan::Age::Old,
    }
}

fn group(kind: GroupKind, bytes: u64) -> Group {
    Group {
        kind,
        bytes,
        at_least: false,
    }
}

/// `/` with `usr > lib > python` and `home > you > (Videos, .local)`, and a stick at /mnt/usb.
fn report() -> DriveReport {
    let system = scan(vec![
        folder("", None, 0, 1000, 50),
        folder("usr", Some(0), 1, 600, 20),
        folder("home", Some(0), 1, 400, 30),
        folder("lib", Some(1), 2, 500, 10),
        folder("you", Some(2), 2, 390, 29),
        folder("python", Some(3), 3, 300, 5),
        folder("Videos", Some(4), 3, 380, 20),
        folder(".local", Some(4), 3, 5, 1),
    ]);
    let stick = scan(vec![
        folder("", None, 0, 5000, 50),
        folder("Photos", Some(0), 1, 2000, 10),
        folder(".Trash-1000", Some(0), 1, 100, 2),
        folder("files", Some(2), 2, 80, 1),
    ]);
    DriveReport {
        groups: DriveGroups {
            groups: vec![
                group(GroupKind::CachesLogsTrash, 25),
                group(GroupKind::YourFiles, 400),
                group(GroupKind::AppsAndSystem, 575),
            ],
            counted: 1000,
            not_counted: Some(10),
            counted_over_used: None,
            partial: false,
        },
        mounts: vec![
            MountReport {
                mount: mounted("/"),
                scan: Ok(system),
                gone: false,
            },
            MountReport {
                mount: mounted("/mnt/usb"),
                scan: Ok(stick),
                gone: false,
            },
        ],
        same: Vec::new(),
        skips: Vec::new(),
        stopped: false,
        largest: crate::largest_files::DriveLargest {
            files: vec![
                big("/home/you/Videos/a.mkv", 300),
                big("/home/you/Videos/ab.mkv", 70),
                big("/usr/lib/python/x.so", 50),
            ],
            ..Default::default()
        },
    }
}

fn moved<'a>(item: &'a Path, bytes: u64, items: u64, trash: &'a Path) -> Moved<'a> {
    Moved {
        item,
        bytes,
        items,
        trash,
        home: Some(Path::new("/home/you")),
        home_trash: Some(Path::new("/home/you/.local/share/Trash")),
    }
}

fn system(report: &DriveReport) -> &Scan {
    report.mounts[0].scan.as_ref().unwrap()
}

fn stick(report: &DriveReport) -> &Scan {
    report.mounts[1].scan.as_ref().unwrap()
}

/// (name, parent's name, bytes, items) of every kept folder, so that an index that points wrong shows.
fn shape(scan: &Scan) -> Vec<(String, Option<String>, u64, u64)> {
    scan.folders
        .iter()
        .map(|found| {
            (
                String::from_utf8_lossy(&found.name).into_owned(),
                found
                    .parent
                    .map(|at| String::from_utf8_lossy(&scan.folders[at].name).into_owned()),
                found.size.bytes,
                found.size.items,
            )
        })
        .collect()
}

fn named(shape: &[(String, Option<String>, u64, u64)], name: &str) -> (Option<String>, u64, u64) {
    let found = shape.iter().find(|(own, ..)| own == name).unwrap();
    (found.1.clone(), found.2, found.3)
}

#[test]
fn a_file_makes_its_folders_smaller_and_the_trash_folders_bigger() {
    let mut report = report();
    let trash = PathBuf::from("/mnt/usb/.Trash-1000");
    after_move(
        &mut report,
        &Moved {
            home_trash: None,
            ..moved(Path::new("/mnt/usb/Photos/big.iso"), 1500, 0, &trash)
        },
    );
    let found = shape(stick(&report));
    assert_eq!(named(&found, "Photos"), (Some(String::new()), 500, 9));
    assert_eq!(named(&found, ".Trash-1000"), (Some(String::new()), 1600, 3));
    assert_eq!(
        named(&found, "files"),
        (Some(".Trash-1000".into()), 1580, 2)
    );
    // What left and what arrived are in the same mount: its total is as it was.
    assert_eq!(named(&found, ""), (None, 5000, 50));
    assert_eq!(
        stick(&report).counted,
        Size {
            bytes: 5000,
            items: 50
        }
    );
}

#[test]
fn a_kept_folder_goes_with_everything_kept_below_it_and_the_indexes_are_made_again() {
    let mut report = report();
    let trash = PathBuf::from("/mnt/usb/.Trash-1000");
    // A made-up move to another mount: the item's mount only shrinks.
    after_move(&mut report, &moved(Path::new("/usr/lib"), 500, 10, &trash));
    let found = shape(system(&report));
    let names: Vec<&str> = found.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(names, ["", "usr", "home", "you", "Videos", ".local"]);
    assert_eq!(named(&found, "usr"), (Some(String::new()), 100, 9));
    assert_eq!(named(&found, ""), (None, 500, 39));
    // The folders after the gap still point at their own parents, with their own sizes.
    assert_eq!(named(&found, "you"), (Some("home".into()), 390, 29));
    assert_eq!(named(&found, "Videos"), (Some("you".into()), 380, 20));
    assert_eq!(named(&found, ".local"), (Some("you".into()), 5, 1));
    assert_eq!(
        system(&report).counted,
        Size {
            bytes: 500,
            items: 39
        }
    );
    // The stick's Trash took it in.
    assert_eq!(named(&shape(stick(&report)), "files").1, 580);
}

#[test]
fn a_folder_that_went_is_not_known_by_name_and_a_new_one_of_that_name_gets_no_old_size() {
    let mut report = report();
    let trash = PathBuf::from("/mnt/usb/.Trash-1000");
    after_move(
        &mut report,
        &moved(Path::new("/home/you/Videos"), 380, 20, &trash),
    );
    let children = known_children(&report, Path::new("/home/you")).unwrap();
    assert!(!children.contains_key(&b"Videos"[..]));
    assert!(children.contains_key(&b".local"[..]));
    // Nothing in the report is called Videos any more.
    assert!(system(&report).folders.iter().all(|f| f.name != b"Videos"));
}

#[test]
fn nothing_goes_below_zero() {
    let mut report = report();
    let trash = PathBuf::from("/mnt/usb/.Trash-1000");
    after_move(
        &mut report,
        &moved(
            Path::new("/home/you/Videos/huge.iso"),
            9_000_000,
            99_999,
            &trash,
        ),
    );
    let found = shape(system(&report));
    assert_eq!(named(&found, "Videos"), (Some("you".into()), 0, 0));
    assert_eq!(named(&found, "you"), (Some("home".into()), 0, 0));
    assert_eq!(named(&found, ""), (None, 0, 0));
}

#[test]
fn the_home_trash_moves_the_same_amount_from_your_files_to_caches_logs_and_trash() {
    let mut report = report();
    let trash = PathBuf::from("/home/you/.local/share/Trash");
    after_move(
        &mut report,
        &moved(Path::new("/home/you/Videos/a.mkv"), 300, 0, &trash),
    );
    let kinds: Vec<(GroupKind, u64)> = report
        .groups
        .groups
        .iter()
        .map(|group| (group.kind, group.bytes))
        .collect();
    assert_eq!(
        kinds,
        [
            (GroupKind::CachesLogsTrash, 325),
            (GroupKind::YourFiles, 100),
            (GroupKind::AppsAndSystem, 575)
        ]
    );
    // Counted, and the figures of the drive, are as they were.
    assert_eq!(report.groups.counted, 1000);
    assert_eq!(report.groups.not_counted, Some(10));
    // The folder Videos is smaller and the one with the Trash in it is bigger; the top is as it was.
    let found = shape(system(&report));
    assert_eq!(named(&found, "Videos").1, 80);
    assert_eq!(named(&found, ".local").1, 305);
    assert_eq!(named(&found, "").1, 1000);
}

#[test]
fn only_what_your_files_held_moves_so_the_groups_still_add_up() {
    let mut report = report();
    report.groups.groups[1].bytes = 40;
    let trash = PathBuf::from("/home/you/.local/share/Trash");
    after_move(
        &mut report,
        &moved(Path::new("/home/you/Videos/a.mkv"), 300, 0, &trash),
    );
    let sum: u64 = report.groups.groups.iter().map(|group| group.bytes).sum();
    assert_eq!(sum, 25 + 40 + 575);
    assert_eq!(report.groups.groups[1].bytes, 0);
    assert_eq!(report.groups.groups[0].bytes, 65);
}

#[test]
fn a_drives_own_trash_changes_no_group() {
    let mut report = report();
    let before = report.groups.clone();
    let trash = PathBuf::from("/mnt/usb/.Trash-1000");
    after_move(
        &mut report,
        &Moved {
            home_trash: None,
            ..moved(Path::new("/mnt/usb/Photos/big.iso"), 1500, 0, &trash)
        },
    );
    assert_eq!(report.groups, before);
}

#[test]
fn largest_files_lose_the_item_and_what_is_below_it_but_not_a_longer_name() {
    let mut report = report();
    let trash = PathBuf::from("/home/you/.local/share/Trash");
    after_move(
        &mut report,
        &moved(Path::new("/home/you/Videos/a.mkv"), 300, 0, &trash),
    );
    let paths: Vec<&[u8]> = report
        .largest
        .files
        .iter()
        .map(|f| f.path.as_slice())
        .collect();
    assert_eq!(
        paths,
        [&b"/home/you/Videos/ab.mkv"[..], b"/usr/lib/python/x.so"]
    );
    after_move(&mut report, &moved(Path::new("/usr/lib"), 500, 10, &trash));
    assert_eq!(report.largest.files.len(), 1);
}

#[test]
fn an_item_in_no_scanned_mount_changes_only_what_it_can() {
    let mut report = report();
    report.mounts[1].scan = Err(Refused::NotAFolder);
    let trash = PathBuf::from("/mnt/usb/.Trash-1000");
    let before = shape(system(&report));
    after_move(
        &mut report,
        &Moved {
            home_trash: None,
            ..moved(Path::new("/mnt/usb/Photos/big.iso"), 1500, 0, &trash)
        },
    );
    assert_eq!(shape(system(&report)), before);
}
