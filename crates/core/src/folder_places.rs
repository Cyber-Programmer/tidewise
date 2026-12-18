//! What a folder inside a browsed folder really is (decision 0023, amendment 9.2b): ordinary, the same files seen
//! twice, another drive, something that is not stored on a disk, boot files on their own partition, or a place
//! Tidewise does not read. Pure: the mounts come in, an answer goes out. Nothing here touches the disk.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::path::{Path, PathBuf};

use crate::drives::{DriveKey, LeftOut, LeftOutWhy};
use crate::mountinfo::{MountDetails, MountKind, mount_kind};
use crate::scan_plan::{SameFiles, Skip};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// An ordinary folder or file, or a mount of this very drive: it opens and is read like any other.
    Plain,
    /// Another mount or a skipped folder shows the same files; they are counted there, not here.
    SameFiles(PathBuf),
    /// Another drive: opening it shows that drive on its own.
    AnotherDrive(DriveKey),
    /// `/proc`, `/sys`, `/dev`, `/run`, a `/tmp` in memory: nothing is stored on a disk.
    NotOnDisk,
    /// `/boot` or `/efi` on a partition of its own.
    BootFiles,
    /// A mount of a kind Tidewise does not read (a network share, a file system it does not know). Holds the type.
    LeftOut(String),
}

/// What is known around the browsed drive.
pub struct Surroundings<'a> {
    /// Every reachable mount of the machine.
    pub table: &'a [MountDetails],
    /// The drive being browsed.
    pub this_drive: &'a DriveKey,
    /// Every listed drive and the points of its mounts.
    pub drives: &'a [(DriveKey, Vec<PathBuf>)],
    /// Mounts of this drive that were not scanned because their files are counted elsewhere.
    pub same: &'a [SameFiles],
    /// Folders a scanned mount left out for the same reason.
    pub skips: &'a [Skip],
    pub left_out: &'a [LeftOut],
}

/// What the entry of a browsed folder at `path` is.
pub fn place_of(path: &Path, around: &Surroundings<'_>) -> Place {
    if let Some(skip) = around.skips.iter().find(|skip| skip.path == path) {
        return Place::SameFiles(skip.same_as.clone());
    }
    if let Some(same) = around.same.iter().find(|same| same.at == path) {
        return Place::SameFiles(same.same_as.clone());
    }
    // Only a mount point can be anything but plain.
    let Some(mount) = around.table.iter().find(|mount| mount.mount.point == path) else {
        return Place::Plain;
    };
    if let Some(left) = around.left_out.iter().find(|left| left.point == path) {
        return match left.why {
            LeftOutWhy::BootFolder => Place::BootFiles,
            LeftOutWhy::UnknownFileSystem => Place::LeftOut(left.fstype.clone()),
        };
    }
    let fstype = mount.mount.fstype.as_str();
    if mount_kind(&mount.mount) == MountKind::Pseudo || matches!(fstype, "tmpfs" | "ramfs") {
        return Place::NotOnDisk;
    }
    match around
        .drives
        .iter()
        .find(|(_, points)| points.iter().any(|point| point == path))
    {
        Some((key, _)) if key == around.this_drive => Place::Plain,
        Some((key, _)) => Place::AnotherDrive(key.clone()),
        None => Place::LeftOut(fstype.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    use crate::mountinfo::Mount;

    fn mount(point: &str, fstype: &str, source: &str) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: point.into(),
                fstype: fstype.into(),
                source: OsString::from(source),
            },
            id: 1,
            parent_id: 0,
            device: (8, 1),
            root: "/".into(),
        }
    }

    fn here() -> DriveKey {
        DriveKey::Source("/dev/sda2".into())
    }

    fn other() -> DriveKey {
        DriveKey::Source("/dev/sdb1".into())
    }

    struct World {
        table: Vec<MountDetails>,
        drives: Vec<(DriveKey, Vec<PathBuf>)>,
        same: Vec<SameFiles>,
        skips: Vec<Skip>,
        left_out: Vec<LeftOut>,
    }

    fn world() -> World {
        World {
            table: vec![
                mount("/", "ext4", "/dev/sda2"),
                mount("/proc", "proc", "proc"),
                mount("/sys", "sysfs", "sysfs"),
                mount("/dev", "devtmpfs", "dev"),
                mount("/run", "tmpfs", "tmpfs"),
                mount("/tmp", "tmpfs", "tmpfs"),
                mount("/boot", "vfat", "/dev/sda1"),
                mount("/home", "ext4", "/dev/sda3"),
                mount("/mnt/backup", "ext4", "/dev/sdb1"),
                mount("/mnt/share", "nfs4", "server:/share"),
                mount("/mnt/weird", "reiserfs", "/dev/sdc1"),
            ],
            drives: vec![
                (here(), vec!["/".into(), "/home".into()]),
                (other(), vec!["/mnt/backup".into()]),
            ],
            same: vec![SameFiles {
                at: "/mnt/btrfs/@home".into(),
                same_as: "/home".into(),
            }],
            skips: vec![Skip {
                path: "/data/home".into(),
                same_as: "/home".into(),
            }],
            left_out: vec![
                LeftOut {
                    point: "/boot".into(),
                    fstype: "vfat".into(),
                    why: LeftOutWhy::BootFolder,
                },
                LeftOut {
                    point: "/mnt/weird".into(),
                    fstype: "reiserfs".into(),
                    why: LeftOutWhy::UnknownFileSystem,
                },
            ],
        }
    }

    fn place(world: &World, path: &str) -> Place {
        place_of(
            Path::new(path),
            &Surroundings {
                table: &world.table,
                this_drive: &here(),
                drives: &world.drives,
                same: &world.same,
                skips: &world.skips,
                left_out: &world.left_out,
            },
        )
    }

    #[test]
    fn an_ordinary_folder_is_plain() {
        let world = world();
        assert_eq!(place(&world, "/usr"), Place::Plain);
        assert_eq!(place(&world, "/home/you/Videos"), Place::Plain);
    }

    #[test]
    fn a_mount_of_this_drive_is_plain_and_opens() {
        assert_eq!(place(&world(), "/home"), Place::Plain);
    }

    #[test]
    fn what_the_kernel_makes_and_memory_is_not_stored_on_a_disk() {
        let world = world();
        for path in ["/proc", "/sys", "/dev", "/run", "/tmp"] {
            assert_eq!(place(&world, path), Place::NotOnDisk, "{path}");
        }
    }

    #[test]
    fn another_drive_names_its_key() {
        assert_eq!(place(&world(), "/mnt/backup"), Place::AnotherDrive(other()));
    }

    #[test]
    fn a_mount_not_scanned_and_a_skipped_folder_say_where_the_same_files_are() {
        let world = world();
        assert_eq!(
            place(&world, "/mnt/btrfs/@home"),
            Place::SameFiles("/home".into())
        );
        assert_eq!(
            place(&world, "/data/home"),
            Place::SameFiles("/home".into())
        );
    }

    #[test]
    fn boot_files_on_their_own_partition_are_named_as_such() {
        assert_eq!(place(&world(), "/boot"), Place::BootFiles);
    }

    #[test]
    fn a_network_share_and_an_unknown_file_system_are_left_out_with_their_type() {
        let world = world();
        assert_eq!(place(&world, "/mnt/share"), Place::LeftOut("nfs4".into()));
        assert_eq!(
            place(&world, "/mnt/weird"),
            Place::LeftOut("reiserfs".into())
        );
    }
}
