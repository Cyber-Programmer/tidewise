//! The groups a drive's bytes fall into, every byte in exactly one (decision 0023, item 4, and the amendments of 18
//! Dec 2026). Pure: sizes come in, groups go out.
//!
//! - **Caches, logs and Trash:** whichever of `~/.cache`, the home Trash, `/var/cache` and `/var/log` are on this drive.
//! - **Your files:** the home folder without the above, on the drive that holds it.
//! - The rest is **Apps and system** on the drive holding `/`, **Other files on this drive** on any other drive that has
//!   groups, left out when it is zero. A drive with none of these folders has only **Files on this drive**.
//! - **Not counted** is the drive's used space minus what was counted, never below zero. When more was counted than
//!   is used (btrfs snapshots share space), that is said, not hidden.
//!
//! Watched folders lie inside each other, and the scanner's total for one includes the inner ones. A folder is
//! taken off an outer one only when both were measured in the same scan of the same mount (a folder on a mount of its
//! own is not inside the outer folder's total). A group says "at least" only when the scan that measured it was
//! stopped, hit a limit, or saw `EIO` or another error: unreadable folders do not cause it, "Not counted" covers them.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::path::PathBuf;

use crate::drives::Role;

/// Which known folder a watched folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderKind {
    /// The person's home folder.
    Home,
    /// `~/.cache`.
    Cache,
    /// The home Trash.
    Trash,
    /// `/var/cache`.
    VarCache,
    /// `/var/log`.
    VarLog,
}

/// What one scanned mount of the drive gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counted {
    /// Everything counted in that mount.
    pub bytes: u64,
    /// The scan was stopped, hit a limit, or saw `EIO` or another error (`!Scan::complete()`).
    pub cut: bool,
}

/// A known folder that is on this drive and was measured. A folder that does not exist, is a link, or is on another
/// drive is not given here at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedFolder {
    pub kind: FolderKind,
    /// Where it is, resolved: only its place under the other folders matters here.
    pub path: PathBuf,
    /// Which of the drive's scanned mounts measured it (an index into the `Counted` list).
    pub mount: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    CachesLogsTrash,
    YourFiles,
    AppsAndSystem,
    OtherFiles,
    FilesOnThisDrive,
}

impl GroupKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::CachesLogsTrash => "Caches, logs and Trash",
            Self::YourFiles => "Your files",
            Self::AppsAndSystem => "Apps and system",
            Self::OtherFiles => "Other files on this drive",
            Self::FilesOnThisDrive => "Files on this drive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Group {
    pub kind: GroupKind,
    pub bytes: u64,
    /// The number is a lower bound.
    pub at_least: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriveGroups {
    pub groups: Vec<Group>,
    /// Everything counted, all mounts together.
    pub counted: u64,
    /// `used − counted`, never below zero; `None` when the drive's used space is not known.
    pub not_counted: Option<u64>,
    /// `counted − used` when more was counted than the drive uses (snapshots and copies share space).
    pub counted_over_used: Option<u64>,
    /// Some scan of the drive was cut, so "Not counted" is not a real figure.
    pub partial: bool,
}

/// The groups of one drive. `used` is its used space, if it answered.
pub fn group_drive(
    role: Role,
    used: Option<u64>,
    mounts: &[Counted],
    folders: &[WatchedFolder],
) -> DriveGroups {
    let counted = mounts
        .iter()
        .fold(0, |sum, mount| u64::saturating_add(sum, mount.bytes));
    let partial = mounts.iter().any(|mount| mount.cut);
    let cut = |index: usize| mounts.get(index).is_some_and(|mount| mount.cut);

    // One folder once, whatever it is called.
    let mut once: Vec<&WatchedFolder> = Vec::new();
    for folder in folders {
        if !once
            .iter()
            .any(|seen| seen.mount == folder.mount && seen.path == folder.path)
        {
            once.push(folder);
        }
    }
    let inside = |inner: &WatchedFolder, outer: &WatchedFolder| {
        inner.mount == outer.mount
            && inner.path != outer.path
            && inner.path.starts_with(&outer.path)
    };
    let known: Vec<&WatchedFolder> = once
        .iter()
        .copied()
        .filter(|f| f.kind != FolderKind::Home)
        .collect();
    let outer: Vec<&WatchedFolder> = known
        .iter()
        .copied()
        .filter(|folder| !known.iter().any(|other| inside(folder, other)))
        .collect();
    // A home inside one of those folders is part of it already.
    let home = once
        .iter()
        .copied()
        .find(|f| f.kind == FolderKind::Home)
        .filter(|home| !known.iter().any(|other| inside(home, other)));

    let caches: u64 = outer.iter().fold(0, |sum, f| sum.saturating_add(f.bytes));
    let in_home: u64 = home.map_or(0, |home| {
        outer
            .iter()
            .filter(|folder| inside(folder, home))
            .fold(0, |sum, f| sum.saturating_add(f.bytes))
    });
    let your_files = home.map(|home| home.bytes.saturating_sub(in_home));
    let rest = counted.saturating_sub(caches.saturating_add(your_files.unwrap_or(0)));

    let mut groups = Vec::new();
    if outer.is_empty() && home.is_none() {
        groups.push(Group {
            kind: GroupKind::FilesOnThisDrive,
            bytes: counted,
            at_least: partial,
        });
    } else {
        if !outer.is_empty() {
            groups.push(Group {
                kind: GroupKind::CachesLogsTrash,
                bytes: caches,
                at_least: outer.iter().any(|folder| cut(folder.mount)),
            });
        }
        if let (Some(home), Some(bytes)) = (home, your_files) {
            groups.push(Group {
                kind: GroupKind::YourFiles,
                bytes,
                at_least: cut(home.mount),
            });
        }
        if rest > 0 {
            let kind = if role == Role::System {
                GroupKind::AppsAndSystem
            } else {
                GroupKind::OtherFiles
            };
            groups.push(Group {
                kind,
                bytes: rest,
                at_least: partial,
            });
        }
    }
    DriveGroups {
        groups,
        counted,
        not_counted: used.map(|used| used.saturating_sub(counted)),
        counted_over_used: used
            .and_then(|used| counted.checked_sub(used))
            .filter(|over| *over > 0),
        partial,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(kind: FolderKind, path: &str, mount: usize, bytes: u64) -> WatchedFolder {
        WatchedFolder {
            kind,
            path: path.into(),
            mount,
            bytes,
        }
    }

    fn whole(bytes: u64) -> Counted {
        Counted { bytes, cut: false }
    }

    fn kinds(groups: &DriveGroups) -> Vec<(GroupKind, u64, bool)> {
        groups
            .groups
            .iter()
            .map(|g| (g.kind, g.bytes, g.at_least))
            .collect()
    }

    use FolderKind::{Cache, Home, Trash, VarCache, VarLog};
    use GroupKind::{AppsAndSystem, CachesLogsTrash, FilesOnThisDrive, OtherFiles, YourFiles};

    /// The system disk: a home with a cache and a Trash inside it, and /var/cache and /var/log.
    fn system_folders() -> Vec<WatchedFolder> {
        vec![
            folder(Home, "/home/u", 0, 40),
            folder(Cache, "/home/u/.cache", 0, 10),
            folder(Trash, "/home/u/.local/share/Trash", 0, 5),
            folder(VarCache, "/var/cache", 0, 8),
            folder(VarLog, "/var/log", 0, 2),
        ]
    }

    #[test]
    fn every_byte_of_the_system_disk_is_in_one_group() {
        let found = group_drive(Role::System, Some(100), &[whole(90)], &system_folders());
        assert_eq!(
            kinds(&found),
            [
                (CachesLogsTrash, 25, false),
                (YourFiles, 25, false),
                (AppsAndSystem, 40, false),
            ]
        );
        assert_eq!(found.groups.iter().map(|g| g.bytes).sum::<u64>(), 90);
        assert_eq!(
            (found.counted, found.not_counted, found.counted_over_used),
            (90, Some(10), None)
        );
        assert!(!found.partial);
    }

    #[test]
    fn a_separate_home_drive_has_the_home_groups_and_other_files() {
        // A second person's folder is on the Home drive: 100 counted, 40 of them in the person's own home.
        let folders = [
            folder(Home, "/home/u", 0, 40),
            folder(Cache, "/home/u/.cache", 0, 10),
            folder(Trash, "/home/u/.local/share/Trash", 0, 5),
        ];
        let found = group_drive(Role::Home, Some(120), &[whole(100)], &folders);
        assert_eq!(
            kinds(&found),
            [
                (CachesLogsTrash, 15, false),
                (YourFiles, 25, false),
                (OtherFiles, 60, false)
            ]
        );
        assert_eq!(found.not_counted, Some(20));
    }

    #[test]
    fn the_system_disk_without_the_home_has_caches_and_apps_only() {
        let folders = [
            folder(VarCache, "/var/cache", 0, 8),
            folder(VarLog, "/var/log", 0, 2),
        ];
        let found = group_drive(Role::System, Some(50), &[whole(30)], &folders);
        assert_eq!(
            kinds(&found),
            [(CachesLogsTrash, 10, false), (AppsAndSystem, 20, false)]
        );
    }

    #[test]
    fn a_var_drive_has_caches_and_other_files_and_a_log_drive_only_caches() {
        let var = [
            folder(VarCache, "/var/cache", 0, 8),
            folder(VarLog, "/var/log", 0, 2),
        ];
        let found = group_drive(Role::Other, Some(50), &[whole(30)], &var);
        assert_eq!(
            kinds(&found),
            [(CachesLogsTrash, 10, false), (OtherFiles, 20, false)]
        );
        // /var/log is a partition of its own: the folder is the whole mount, nothing is left over.
        let log = [folder(VarLog, "/var/log", 0, 7)];
        let found = group_drive(Role::Other, Some(9), &[whole(7)], &log);
        assert_eq!(kinds(&found), [(CachesLogsTrash, 7, false)]);
        assert_eq!(found.not_counted, Some(2));
    }

    #[test]
    fn var_log_on_a_mount_of_its_own_inside_var_cache_mount_is_added_not_taken_off() {
        // /var is one mount (index 0) and /var/log another (index 1) of the same drive: the log is not in /var's total.
        let folders = [
            folder(VarCache, "/var/cache", 0, 8),
            folder(VarLog, "/var/log", 1, 2),
        ];
        let found = group_drive(Role::System, Some(100), &[whole(30), whole(2)], &folders);
        assert_eq!(
            kinds(&found),
            [(CachesLogsTrash, 10, false), (AppsAndSystem, 22, false)]
        );
    }

    #[test]
    fn a_cache_on_a_mount_of_its_own_inside_home_is_not_taken_off_the_home() {
        let folders = [
            folder(Home, "/home/u", 0, 40),
            folder(Cache, "/home/u/.cache", 1, 10),
        ];
        let found = group_drive(Role::Home, Some(100), &[whole(40), whole(10)], &folders);
        assert_eq!(
            kinds(&found),
            [(CachesLogsTrash, 10, false), (YourFiles, 40, false)]
        );
    }

    #[test]
    fn a_drive_with_none_of_the_folders_has_only_files_on_this_drive() {
        let found = group_drive(Role::Other, Some(10), &[whole(6)], &[]);
        assert_eq!(kinds(&found), [(FilesOnThisDrive, 6, false)]);
        assert_eq!(found.not_counted, Some(4));
        let empty = group_drive(Role::Other, Some(10), &[whole(0)], &[]);
        assert_eq!(kinds(&empty), [(FilesOnThisDrive, 0, false)]);
    }

    #[test]
    fn two_names_for_one_folder_count_once() {
        let folders = [
            folder(Cache, "/home/u/.cache", 0, 10),
            folder(Trash, "/home/u/.cache", 0, 10),
        ];
        let found = group_drive(Role::Other, None, &[whole(10)], &folders);
        assert_eq!(kinds(&found), [(CachesLogsTrash, 10, false)]);
    }

    #[test]
    fn a_home_inside_a_cache_folder_is_part_of_the_cache() {
        let folders = [
            folder(VarCache, "/var/cache", 0, 30),
            folder(Home, "/var/cache/home", 0, 12),
        ];
        let found = group_drive(Role::System, None, &[whole(50)], &folders);
        assert_eq!(
            kinds(&found),
            [(CachesLogsTrash, 30, false), (AppsAndSystem, 20, false)]
        );
    }

    #[test]
    fn unreadable_folders_never_make_a_group_say_at_least_but_a_cut_scan_does() {
        let whole_scan = group_drive(Role::System, Some(100), &[whole(90)], &system_folders());
        assert!(whole_scan.groups.iter().all(|g| !g.at_least));
        let cut = Counted {
            bytes: 90,
            cut: true,
        };
        let found = group_drive(Role::System, Some(100), &[cut], &system_folders());
        assert!(found.groups.iter().all(|g| g.at_least));
        assert!(found.partial);
    }

    #[test]
    fn at_least_follows_the_scan_that_measured_the_group() {
        // /var/log's mount was cut; the home was measured whole.
        let folders = [
            folder(Home, "/home/u", 0, 40),
            folder(VarLog, "/var/log", 1, 2),
        ];
        let cut = Counted {
            bytes: 2,
            cut: true,
        };
        let found = group_drive(Role::System, Some(100), &[whole(80), cut], &folders);
        assert_eq!(
            kinds(&found),
            [
                (CachesLogsTrash, 2, true),
                (YourFiles, 40, false),
                (AppsAndSystem, 40, true)
            ]
        );
    }

    #[test]
    fn more_counted_than_used_is_said_and_the_groups_stay() {
        let found = group_drive(Role::System, Some(100), &[whole(120)], &system_folders());
        assert_eq!(found.not_counted, Some(0));
        assert_eq!(found.counted_over_used, Some(20));
        assert_eq!(found.groups.iter().map(|g| g.bytes).sum::<u64>(), 120);
    }

    #[test]
    fn a_drive_that_did_not_answer_has_no_not_counted() {
        let found = group_drive(Role::System, None, &[whole(90)], &system_folders());
        assert_eq!((found.not_counted, found.counted_over_used), (None, None));
    }

    #[test]
    fn the_groups_always_add_up_to_what_was_counted() {
        // Every mix of the five folders, with sizes that nest the way real ones do.
        let all = system_folders();
        for mask in 0..32_u32 {
            let folders: Vec<_> = all
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, f)| f.clone())
                .collect();
            for role in [Role::System, Role::Home, Role::Other] {
                let found = group_drive(role, Some(1000), &[whole(90)], &folders);
                let sum: u64 = found.groups.iter().map(|g| g.bytes).sum();
                assert_eq!(sum, 90, "mask {mask} {role:?}: {found:?}");
            }
        }
    }

    #[test]
    fn sums_never_overflow() {
        let folders = [
            folder(Home, "/h", 0, u64::MAX),
            folder(Cache, "/h/.cache", 0, u64::MAX),
        ];
        let found = group_drive(Role::System, Some(1), &[whole(u64::MAX)], &folders);
        assert_eq!(found.counted, u64::MAX);
    }

    #[test]
    fn labels_are_the_words_of_the_screen() {
        assert_eq!(CachesLogsTrash.label(), "Caches, logs and Trash");
        assert_eq!(YourFiles.label(), "Your files");
        assert_eq!(AppsAndSystem.label(), "Apps and system");
        assert_eq!(OtherFiles.label(), "Other files on this drive");
        assert_eq!(FilesOnThisDrive.label(), "Files on this drive");
    }
}
