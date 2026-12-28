//! The quick rules of Move to Trash (WBS 9.6, decision 0023): what is never moved, told from the path and the mount
//! table alone. Pure: nothing here touches a disk, so a dead network folder can never hold it up.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use crate::drive_scan::holder;
use crate::mountinfo::{MountDetails, MountKind, mount_kind, reachable};
use crate::trash_refusal::Why;

/// What the rules are judged against.
pub struct Around<'a> {
    /// The home folder, with every link already followed.
    pub home: &'a Path,
    /// `user_dirs::main_folders`.
    pub main_folders: &'a [PathBuf],
    pub home_trash: Option<&'a Path>,
    /// Every line of mountinfo, covered mounts too.
    pub table: &'a [MountDetails],
}

/// The mount the item is on, or why it stays where it is.
pub fn mount_of(item: &Path, around: &Around<'_>) -> Result<MountDetails, Why> {
    let plain = item
        .components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
    if !item.is_absolute() || !plain {
        return Err(Why::BadPath);
    }
    if item.parent().is_none() {
        return Err(Why::Root);
    }
    if item == around.home {
        return Err(Why::Home);
    }
    if around.home.starts_with(item) {
        return Err(Why::HoldsHome);
    }
    for name in item.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.as_bytes()),
        _ => None,
    }) {
        if WINDOWS_SYSTEM
            .iter()
            .any(|system| name.eq_ignore_ascii_case(system.as_bytes()))
        {
            return Err(Why::WindowsSystem);
        }
        if name.starts_with(b".") {
            return Err(Why::Hidden);
        }
    }
    if let Some(trash) = around.home_trash
        && (item.starts_with(trash) || trash.starts_with(item))
    {
        return Err(Why::Trash);
    }
    // Every line, so that a mount hidden under another still counts as one the item holds.
    for mount in around.table {
        if mount.mount.point == item {
            return Err(Why::MountPoint);
        }
        if mount.mount.point.starts_with(item) {
            return Err(Why::HoldsMount);
        }
    }
    for folder in around.main_folders {
        if folder == item {
            return Err(Why::MainFolder);
        }
        if folder.starts_with(item) {
            return Err(Why::HoldsMainFolder);
        }
    }
    let seen = reachable(around.table.to_vec());
    let (Some(mount), Some(root)) = (holder(&seen, item), holder(&seen, Path::new("/"))) else {
        return Err(Why::NotALocalDrive);
    };
    let fstype = mount.mount.fstype.as_str();
    if mount_kind(&mount.mount) != MountKind::Local || matches!(fstype, "tmpfs" | "ramfs") {
        return Err(Why::NotALocalDrive);
    }
    // btrfs gives each subvolume a device number of its own and one source; other file systems may be named twice.
    let system = mount.mount.source == root.mount.source || mount.device == root.device;
    if system && !item.starts_with(around.home) {
        return Err(Why::OutsideHome);
    }
    Ok(mount.clone())
}

/// What Windows keeps for itself at the top of a drive (the names are compared without letter case).
const WINDOWS_SYSTEM: [&str; 2] = ["$RECYCLE.BIN", "System Volume Information"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mountinfo::Mount;

    fn mount(id: u64, point: &str, fstype: &str, source: &str) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: point.into(),
                fstype: fstype.into(),
                source: source.into(),
            },
            id,
            parent_id: 1,
            device: (8, u32::try_from(id).unwrap()),
            root: "/".into(),
        }
    }

    fn table() -> Vec<MountDetails> {
        vec![
            mount(1, "/", "ext4", "/dev/sda2"),
            mount(2, "/proc", "proc", "proc"),
            mount(3, "/tmp", "tmpfs", "tmpfs"),
            mount(4, "/mnt/usb", "vfat", "/dev/sdb1"),
            mount(5, "/mnt/share", "nfs4", "server:/share"),
            mount(6, "/mnt/fuse", "fuseblk", "/dev/sdc1"),
            mount(7, "/home/u/remote", "fuse.sshfs", "u@host:"),
            mount(8, "/home/u/Work/disk", "ext4", "/dev/sdd1"),
            mount(9, "/mnt/usb/inner", "ext4", "/dev/sde1"),
        ]
    }

    fn judge(item: &str) -> Result<u64, Why> {
        let table = table();
        let main = [
            "/home/u/Documents",
            "/home/u/Music/Albums",
            "/mnt/usb/Films",
        ]
        .map(PathBuf::from);
        let around = Around {
            home: Path::new("/home/u"),
            main_folders: &main,
            home_trash: Some(Path::new("/home/u/data/Trash")),
            table: &table,
        };
        mount_of(Path::new(item), &around).map(|mount| mount.id)
    }

    fn refused(why: Why, items: &[&str]) {
        for item in items {
            assert_eq!(judge(item), Err(why), "{item}");
        }
    }

    #[test]
    fn ordinary_items_pass_with_their_mount() {
        for item in [
            "/home/u/notes.txt",
            "/home/u/Documents/old",
            "/home/u/a b/c",
        ] {
            assert_eq!(judge(item), Ok(1), "{item}");
        }
        assert_eq!(judge("/mnt/usb/photos/2019"), Ok(4));
        assert_eq!(judge("/home/u/Work/disk/thing"), Ok(8));
    }

    #[test]
    fn a_path_that_is_not_absolute_or_climbs_is_refused() {
        refused(Why::BadPath, &["", "home/u/a", "/home/u/a/../b", "a"]);
    }

    #[test]
    fn the_root_is_refused() {
        refused(Why::Root, &["/"]);
    }

    #[test]
    fn home_and_what_holds_it_are_refused() {
        refused(Why::Home, &["/home/u", "/home/u/"]);
        refused(Why::HoldsHome, &["/home"]);
    }

    #[test]
    fn a_hidden_part_anywhere_is_refused() {
        refused(
            Why::Hidden,
            &[
                "/home/u/.config",
                "/home/u/.local/share/x",
                "/home/u/project/.git/objects",
                "/mnt/usb/.Trash-1000",
                "/mnt/usb/a/.hidden",
            ],
        );
    }

    #[test]
    fn a_main_folder_and_one_that_holds_one_are_refused() {
        refused(
            Why::MainFolder,
            &[
                "/home/u/Documents",
                "/home/u/Music/Albums",
                "/mnt/usb/Films",
            ],
        );
        refused(Why::HoldsMainFolder, &["/home/u/Music"]);
    }

    #[test]
    fn a_mount_point_and_a_folder_holding_one_are_refused() {
        refused(Why::MountPoint, &["/mnt/usb", "/home/u/Work/disk"]);
        refused(Why::HoldsMount, &["/home/u/Work", "/mnt"]);
    }

    #[test]
    fn a_trash_what_is_in_it_and_what_holds_it_are_refused() {
        refused(
            Why::Trash,
            &[
                "/home/u/data/Trash",
                "/home/u/data/Trash/files/x",
                "/home/u/data",
            ],
        );
    }

    #[test]
    fn on_the_system_disk_only_home_is_allowed() {
        refused(
            Why::OutsideHome,
            &["/etc/fstab", "/home/other/file", "/var"],
        );
        // The same disk mounted a second time (a bind mount, another subvolume) is still the system disk.
        let mut table = table();
        table.push(mount(20, "/srv/again", "ext4", "/dev/sda2"));
        let around = Around {
            home: Path::new("/home/u"),
            main_folders: &[],
            home_trash: None,
            table: &table,
        };
        assert_eq!(
            mount_of(Path::new("/srv/again/x"), &around).map(|mount| mount.id),
            Err(Why::OutsideHome)
        );
    }

    #[test]
    fn only_local_drives_are_taken_from() {
        refused(
            Why::NotALocalDrive,
            &[
                "/proc/1/x",
                "/tmp/x",
                "/mnt/share/x",
                "/mnt/fuse/x",
                "/home/u/remote/x",
            ],
        );
    }

    #[test]
    fn with_no_root_mount_nothing_is_taken() {
        let table = [mount(4, "/mnt/usb", "vfat", "/dev/sdb1")];
        let around = Around {
            home: Path::new("/home/u"),
            main_folders: &[],
            home_trash: None,
            table: &table,
        };
        assert_eq!(
            mount_of(Path::new("/mnt/usb/a"), &around),
            Err(Why::NotALocalDrive)
        );
    }

    #[test]
    fn windows_system_folders_are_refused_on_every_drive_in_any_letter_case() {
        refused(
            Why::WindowsSystem,
            &[
                "/mnt/usb/$RECYCLE.BIN",
                "/mnt/usb/$Recycle.Bin/S-1-5/file",
                "/mnt/usb/system volume information",
                "/mnt/usb/System Volume Information/x",
                "/home/u/copy/$RECYCLE.BIN/x",
            ],
        );
    }
}
