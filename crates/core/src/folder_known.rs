//! What the finished scan of a drive already says about a browsed folder (decision 0023, amendment 9.2b). The scan
//! keeps three levels below each mount's top; a folder up to two levels down has its subfolders' sizes there, and a
//! folder that is the top of another mount of the same drive has that mount's whole size. Pure.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use tidewise_scan::KEPT_LEVELS;

use crate::drive_scan::{DriveReport, MountReport};

/// A size taken from the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownSize {
    pub bytes: u64,
    pub items: u64,
    /// The scan that measured it did not finish: the figure is only part of the total.
    pub at_least: bool,
}

/// The sizes of the folders directly inside `folder` that the scan kept, by name. `None` when the scan cannot tell
/// (the folder is deeper than the kept levels, is not found in the scan, or no scanned mount holds it).
pub fn known_children(report: &DriveReport, folder: &Path) -> Option<HashMap<Vec<u8>, KnownSize>> {
    let mount = holding(report, folder)?;
    let scan = mount.scan.as_ref().ok()?;
    let inside = folder.strip_prefix(&mount.mount.mount.point).ok()?;
    let mut at = 0;
    let mut level = 0;
    for part in inside.components() {
        let name = part.as_os_str().as_bytes();
        at = scan
            .folders
            .iter()
            .position(|found| found.parent == Some(at) && found.name == name)?;
        level += 1;
    }
    // The children of a folder on the last kept level were not kept.
    if level >= KEPT_LEVELS {
        return None;
    }
    let at_least = !scan.complete();
    Some(
        scan.folders
            .iter()
            .filter(|found| found.parent == Some(at))
            .map(|found| {
                (
                    found.name.clone(),
                    KnownSize {
                        bytes: found.size.bytes,
                        items: found.size.items,
                        at_least,
                    },
                )
            })
            .collect(),
    )
}

/// The whole size of the scanned mount at `point`.
pub fn mount_size(report: &DriveReport, point: &Path) -> Option<KnownSize> {
    let mount = report
        .mounts
        .iter()
        .find(|found| found.mount.mount.point == point)?;
    let scan = mount.scan.as_ref().ok()?;
    let top = scan.folders.first()?;
    Some(KnownSize {
        bytes: top.size.bytes,
        items: top.size.items,
        at_least: !scan.complete(),
    })
}

/// The scanned mount that holds `path`: the deepest one whose point is a prefix, with a scan that ran.
pub(crate) fn holding<'a>(report: &'a DriveReport, path: &Path) -> Option<&'a MountReport> {
    report
        .mounts
        .iter()
        .filter(|found| found.scan.is_ok() && path.starts_with(&found.mount.mount.point))
        .max_by_key(|found| found.mount.mount.point.as_os_str().len())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tidewise_scan::{Coverage, Ended, Folder, MountId, Refused, Scan, Size};

    use super::*;
    use crate::drive_groups::DriveGroups;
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

    fn scan(folders: Vec<Folder>, ended: Ended) -> Scan {
        let counted = folders.first().map(|top| top.size).unwrap_or_default();
        Scan {
            mount_id: MountId::Unique(1),
            folders,
            watched: Vec::new(),
            counted,
            looked: 0,
            ended,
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

    fn report(mounts: Vec<(&str, Result<Scan, Refused>)>) -> DriveReport {
        DriveReport {
            groups: DriveGroups::default(),
            mounts: mounts
                .into_iter()
                .map(|(point, scan)| MountReport {
                    mount: mounted(point),
                    scan,
                    gone: false,
                })
                .collect(),
            same: Vec::new(),
            skips: Vec::new(),
            stopped: false,
            largest: Default::default(),
        }
    }

    /// `/` holds usr (level 1) > lib (2) > python (3); and home (1) > you (2) > Videos (3).
    fn tree(ended: Ended) -> Scan {
        scan(
            vec![
                folder("", None, 0, 1000, 50),
                folder("usr", Some(0), 1, 600, 20),
                folder("home", Some(0), 1, 400, 30),
                folder("lib", Some(1), 2, 500, 10),
                folder("you", Some(2), 2, 390, 29),
                folder("python", Some(3), 3, 300, 5),
                folder("Videos", Some(4), 3, 380, 20),
            ],
            ended,
        )
    }

    #[test]
    fn the_children_of_the_top_and_of_two_levels_down_come_from_the_scan() {
        let report = report(vec![("/", Ok(tree(Ended::Whole)))]);
        let top = known_children(&report, Path::new("/")).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(
            top.get(&b"usr"[..]),
            Some(&KnownSize {
                bytes: 600,
                items: 20,
                at_least: false
            })
        );
        let lib = known_children(&report, Path::new("/usr/lib")).unwrap();
        assert_eq!(lib.get(&b"python"[..]).map(|size| size.bytes), Some(300));
        let you = known_children(&report, Path::new("/home/you")).unwrap();
        assert_eq!(you.get(&b"Videos"[..]).map(|size| size.bytes), Some(380));
    }

    #[test]
    fn a_folder_three_levels_down_or_not_in_the_scan_is_not_known() {
        let report = report(vec![("/", Ok(tree(Ended::Whole)))]);
        assert_eq!(known_children(&report, Path::new("/usr/lib/python")), None);
        assert_eq!(known_children(&report, Path::new("/nope")), None);
        assert_eq!(known_children(&report, Path::new("/usr/nope/x")), None);
    }

    #[test]
    fn the_deepest_scanned_mount_holding_the_folder_is_used() {
        let home = scan(
            vec![
                folder("", None, 0, 90, 3),
                folder("you", Some(0), 1, 80, 2),
                folder("Music", Some(1), 2, 70, 1),
            ],
            Ended::Whole,
        );
        let report = report(vec![("/", Ok(tree(Ended::Whole))), ("/home", Ok(home))]);
        let you = known_children(&report, Path::new("/home/you")).unwrap();
        assert_eq!(you.get(&b"Music"[..]).map(|size| size.bytes), Some(70));
    }

    #[test]
    fn a_scan_that_did_not_finish_says_at_least() {
        let report = report(vec![("/", Ok(tree(Ended::Stopped)))]);
        let top = known_children(&report, Path::new("/")).unwrap();
        assert!(top.values().all(|size| size.at_least));
    }

    #[test]
    fn a_mount_that_was_refused_knows_nothing() {
        let report = report(vec![(
            "/",
            Err(Refused::Unreadable(std::io::ErrorKind::PermissionDenied)),
        )]);
        assert_eq!(known_children(&report, Path::new("/")), None);
        assert_eq!(mount_size(&report, Path::new("/")), None);
    }

    #[test]
    fn another_mount_of_the_drive_has_its_whole_size_and_says_at_least_when_cut() {
        let home = |ended| {
            scan(
                vec![folder("", None, 0, 90, 3), folder("you", Some(0), 1, 80, 2)],
                ended,
            )
        };
        let whole = report(vec![
            ("/", Ok(tree(Ended::Whole))),
            ("/home", Ok(home(Ended::Whole))),
        ]);
        assert_eq!(
            mount_size(&whole, Path::new("/home")),
            Some(KnownSize {
                bytes: 90,
                items: 3,
                at_least: false
            })
        );
        let cut = report(vec![
            ("/", Ok(tree(Ended::Whole))),
            ("/home", Ok(home(Ended::Stopped))),
        ]);
        assert_eq!(
            mount_size(&cut, Path::new("/home")).map(|size| size.at_least),
            Some(true)
        );
        assert_eq!(mount_size(&cut, Path::new("/elsewhere")), None);
    }

    #[test]
    fn the_scanned_top_is_named_by_the_mounts_point_and_a_path_is_relative_to_it() {
        let _ = PathBuf::new();
        let report = report(vec![("/mnt/usb", Ok(tree(Ended::Whole)))]);
        let usb = known_children(&report, Path::new("/mnt/usb/usr")).unwrap();
        assert_eq!(usb.get(&b"lib"[..]).map(|size| size.bytes), Some(500));
    }
}
