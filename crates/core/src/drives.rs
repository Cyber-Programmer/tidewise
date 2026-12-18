//! The drives Storage shows (decision 0023, items 1 and 2, and the 18 Dec 2026 amendments): which mounts are drives,
//! which of them are one drive, what each is called and how full it is. The choosing is pure (mounts in, drives out);
//! only the look at each drive (`statvfs`, sysfs, udev) touches the machine, on a thread of its own with a time limit,
//! so a drive that does not answer never holds the list up.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustix::fs::statvfs;

use crate::block_device::{
    DevNumber, Facts, Roots, block_rdev, device_facts, plain_name, source_device,
};
use crate::mountinfo::{MountDetails, MountKind, mount_kind, reachable};
use crate::within::within;

/// What makes two mounts one drive: the number of the block device behind the source, else the source's text
/// (`/dev/mapper/x` and `/dev/dm-0` are the same device).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum DriveKey {
    Device(DevNumber),
    Source(OsString),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The drive that holds `/`.
    System,
    /// A drive of its own that holds the person's home folder.
    Home,
    Other,
}

/// Bytes, as `statvfs` says them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Space {
    /// `f_blocks − f_bfree`.
    pub used: u64,
    /// `f_bavail`: what a person can still write.
    pub available: u64,
    /// `f_bfree − f_bavail`: kept back for root.
    pub reserved: u64,
}

impl Space {
    /// From `statvfs`: the counts are in blocks of `block_size` bytes. Sums saturate.
    pub fn from_blocks(blocks: u64, free: u64, available: u64, block_size: u64) -> Self {
        Self {
            used: blocks.saturating_sub(free).saturating_mul(block_size),
            available: available.saturating_mul(block_size),
            reserved: free.saturating_sub(available).saturating_mul(block_size),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub key: DriveKey,
    pub role: Role,
    pub name: String,
    pub usb: bool,
    pub btrfs: bool,
    /// An NTFS drive through `ntfs-3g` (`fuseblk`): shown for viewing only, not measured until the VM check.
    pub unverified: bool,
    /// The block device behind the source, when there is one.
    pub device: Option<DevNumber>,
    /// Its reachable mounts, in the kernel's order.
    pub mounts: Vec<MountDetails>,
    pub space: Option<Space>,
    /// `false` while no look has been made, and for a drive that did not answer in time.
    pub answered: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOutWhy {
    /// `/boot`, `/efi` or `/boot/efi`, and nothing else of its drive: named in the technical details only.
    BootFolder,
    /// A file system Storage does not know on a device, so the screen can say why it is not shown.
    UnknownFileSystem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub point: PathBuf,
    pub fstype: String,
    pub why: LeftOutWhy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub drives: Vec<Drive>,
    pub left_out: Vec<LeftOut>,
}

/// The folders that hold a computer's boot files, named only in the technical details.
const BOOT_FOLDERS: [&str; 3] = ["/boot", "/efi", "/boot/efi"];

/// The block device behind a mount's source on this machine (see [`source_device`]).
pub fn device_behind(mount: &MountDetails) -> Option<DevNumber> {
    source_device(&mount.mount.source, mount.device, &block_rdev)
}

/// Which mounts are drives, and which are one. `source_device` gives the block device number behind a mount's
/// source. `home` is the person's home folder, resolved once by the caller. A mount that another mount hides is
/// dropped first.
pub fn plan_drives(
    details: Vec<MountDetails>,
    source_device: &dyn Fn(&MountDetails) -> Option<DevNumber>,
    home: Option<&Path>,
) -> Listing {
    let mounts = reachable(details);
    let mut left_out = Vec::new();
    // Drives in the order their first mount appears: (key, device, mounts, any mount of a fuse driver).
    let mut groups: Vec<(DriveKey, Option<DevNumber>, Vec<MountDetails>, bool)> = Vec::new();
    for mount in &mounts {
        let on_device = mount.mount.source.as_bytes().starts_with(b"/");
        let fstype = mount.mount.fstype.as_str();
        let unverified = match mount_kind(&mount.mount) {
            MountKind::Local if fstype != "tmpfs" => false,
            MountKind::Fuse if fstype == "fuseblk" && on_device => true,
            MountKind::Unknown if on_device => {
                left_out.push(LeftOut {
                    point: mount.mount.point.clone(),
                    fstype: fstype.to_string(),
                    why: LeftOutWhy::UnknownFileSystem,
                });
                continue;
            }
            _ => continue,
        };
        let device = source_device(mount);
        let key = device.map_or_else(
            || DriveKey::Source(mount.mount.source.clone()),
            DriveKey::Device,
        );
        match groups.iter_mut().find(|group| group.0 == key) {
            Some(group) => {
                group.2.push(mount.clone());
                group.3 |= unverified;
            }
            None => groups.push((key, device, vec![mount.clone()], unverified)),
        }
    }
    // A drive whose every mount is a boot folder is left out; sharing a source with anything else keeps it whole.
    let is_boot = |mount: &MountDetails| {
        BOOT_FOLDERS
            .iter()
            .any(|folder| mount.mount.point == Path::new(folder))
    };
    groups.retain(|group| {
        if !group.2.iter().all(is_boot) {
            return true;
        }
        for mount in &group.2 {
            left_out.push(LeftOut {
                point: mount.mount.point.clone(),
                fstype: mount.mount.fstype.clone(),
                why: LeftOutWhy::BootFolder,
            });
        }
        false
    });
    // The mount that holds the home folder: the deepest one above it, whatever kind it is.
    let holder = home.and_then(|home| {
        mounts
            .iter()
            .filter(|mount| home.starts_with(&mount.mount.point))
            .max_by_key(|mount| mount.mount.point.as_os_str().len())
    });
    let mut drives: Vec<Drive> = groups
        .into_iter()
        .map(|(key, device, mounts, unverified)| {
            let holds_root = mounts
                .iter()
                .any(|mount| mount.mount.point == Path::new("/"));
            let holds_home =
                holder.is_some_and(|holder| mounts.iter().any(|mount| mount.id == holder.id));
            let role = if holds_root {
                Role::System
            } else if holds_home {
                Role::Home
            } else {
                Role::Other
            };
            Drive {
                key,
                role,
                name: role_name(role).to_string(),
                usb: false,
                btrfs: mounts.iter().any(|mount| mount.mount.fstype == "btrfs"),
                unverified,
                device,
                mounts,
                space: None,
                answered: false,
            }
        })
        .collect();
    // `sort_by_key` is stable: the others stay in the kernel's order.
    drives.sort_by_key(|drive| match drive.role {
        Role::System => 0,
        Role::Home => 1,
        Role::Other => 2,
    });
    Listing { drives, left_out }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "System disk",
        Role::Home => "Home",
        Role::Other => "Drive",
    }
}

/// What a look at one drive found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub facts: Facts,
    pub space: Option<Space>,
}

pub type LookFn = dyn Fn(&Drive) -> Look + Send + Sync;

/// Looks at every drive at once, each on a thread of its own, and waits at most `limit` in all. A drive that does not
/// answer in time stays unanswered, with no space and no facts; its thread is left behind.
pub fn look_at_drives(listing: Listing, look: Arc<LookFn>, limit: Duration) -> Listing {
    let Listing {
        mut drives,
        left_out,
    } = listing;
    let found: Vec<Option<Look>> = std::thread::scope(|scope| {
        let waiting: Vec<_> = drives
            .iter()
            .map(|drive| {
                let (look, drive) = (Arc::clone(&look), drive.clone());
                std::thread::Builder::new()
                    .name("drive-wait".to_string())
                    .spawn_scoped(scope, move || {
                        within(
                            "drive-look",
                            limit,
                            limit,
                            move || look(&drive),
                            |found| found,
                        )
                    })
                    .ok()
            })
            .collect();
        waiting
            .into_iter()
            .map(|handle| handle?.join().ok().flatten())
            .collect()
    });
    for (drive, found) in drives.iter_mut().zip(found) {
        let Some(found) = found else {
            continue;
        };
        drive.answered = true;
        drive.usb = found.facts.usb;
        drive.space = found.space;
        if drive.role == Role::Other {
            drive.name = plain_name(&found.facts);
        }
    }
    Listing { drives, left_out }
}

/// The real look: `statvfs` of the drive's first mount, and what sysfs and udev know of its device.
pub fn system_look(sys: PathBuf, udev: PathBuf) -> Arc<LookFn> {
    Arc::new(move |drive| {
        let facts = drive
            .device
            .map(|device| {
                device_facts(
                    &Roots {
                        sys: &sys,
                        udev: &udev,
                    },
                    device,
                )
            })
            .unwrap_or_default();
        let space = drive.mounts.first().and_then(|mount| {
            let found = statvfs(&mount.mount.point).ok()?;
            Some(Space::from_blocks(
                found.f_blocks,
                found.f_bfree,
                found.f_bavail,
                found.f_frsize,
            ))
        });
        Look { facts, space }
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use super::*;
    use crate::mountinfo::parse_mount_details;
    use crate::testing::TempDir;

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/storage/mountinfo")
            .join(name);
        fs::read(path).unwrap()
    }

    /// The device numbers a real machine would find behind the fixtures' sources.
    fn device_of(mount: &MountDetails) -> Option<DevNumber> {
        match mount.mount.source.to_str()? {
            "/dev/sda2" => Some((8, 2)),
            "/dev/dm-0" | "/dev/mapper/cryptroot" => Some((254, 0)),
            source if !source.starts_with('/') => None,
            _ => (mount.device.0 != 0).then_some(mount.device),
        }
    }

    fn plan_text(text: &[u8], home: &str) -> Listing {
        plan_drives(parse_mount_details(text), &device_of, Some(Path::new(home)))
    }

    fn plan(file: &str, home: &str) -> Listing {
        plan_text(&fixture(file), home)
    }

    fn points(drive: &Drive) -> Vec<String> {
        drive
            .mounts
            .iter()
            .map(|m| m.mount.point.display().to_string())
            .collect()
    }

    fn roles(listing: &Listing) -> Vec<Role> {
        listing.drives.iter().map(|drive| drive.role).collect()
    }

    fn left_out(listing: &Listing) -> Vec<(String, String, LeftOutWhy)> {
        listing
            .left_out
            .iter()
            .map(|l| (l.point.display().to_string(), l.fstype.clone(), l.why))
            .collect()
    }

    #[test]
    fn the_hosts_real_mounts_are_one_drive_and_the_boot_folder_is_named() {
        let found = plan("host.txt", "/home/u");
        assert_eq!(roles(&found), [Role::System]);
        assert_eq!(points(&found.drives[0]), ["/"]);
        assert_eq!(
            left_out(&found),
            [("/boot".into(), "vfat".into(), LeftOutWhy::BootFolder)]
        );
    }

    #[test]
    fn nothing_at_all_is_an_empty_list() {
        assert_eq!(plan_text(b"", "/home/u"), Listing::default());
        assert_eq!(
            plan_text(b"1 0 0:1 / /proc rw - proc proc rw\n", "/home/u"),
            Listing::default()
        );
    }

    #[test]
    fn a_separate_home_partition_is_its_own_drive() {
        let found = plan("home-separate.txt", "/home/u");
        assert_eq!(roles(&found), [Role::System, Role::Home]);
        assert_eq!(points(&found.drives[1]), ["/home"]);
    }

    #[test]
    fn a_home_on_the_root_drive_gives_no_home_drive() {
        assert_eq!(
            roles(&plan("home-separate.txt", "/root")),
            [Role::System, Role::Other]
        );
        assert_eq!(roles(&plan("host.txt", "/home/u")), [Role::System]);
    }

    #[test]
    fn a_home_that_is_a_bind_mount_of_the_same_disk_is_one_drive() {
        let found = plan("home-bind.txt", "/home/u");
        assert_eq!(roles(&found), [Role::System]);
        assert_eq!(points(&found.drives[0]), ["/", "/home"]);
    }

    #[test]
    fn btrfs_mounts_of_one_source_are_one_drive() {
        let found = plan("btrfs.txt", "/home/u");
        assert_eq!(roles(&found), [Role::System]);
        assert_eq!(
            points(&found.drives[0]),
            ["/", "/home", "/.snapshots", "/mnt/top"]
        );
        assert!(found.drives[0].btrfs);
        assert_eq!(found.drives[0].device, Some((8, 2)));
        assert_eq!(left_out(&found).len(), 1);
    }

    #[test]
    fn one_disk_under_two_names_is_one_drive() {
        let found = plan("luks.txt", "/home/u");
        assert_eq!(found.drives.len(), 1);
        assert_eq!(points(&found.drives[0]), ["/", "/srv"]);
        assert_eq!(found.drives[0].key, DriveKey::Device((254, 0)));
    }

    #[test]
    fn a_source_that_is_no_block_device_is_grouped_by_its_text() {
        let text = b"1 0 0:1 / / rw - zfs rpool/root rw\n2 1 0:2 / /home rw - zfs rpool/home rw\n3 1 0:3 /sub /x rw - zfs rpool/root rw\n";
        let found = plan_text(text, "/home/u");
        assert_eq!(found.drives.len(), 2);
        assert_eq!(found.drives[0].key, DriveKey::Source("rpool/root".into()));
        assert_eq!(points(&found.drives[0]), ["/", "/x"]);
    }

    #[test]
    fn a_boot_folder_that_shares_a_source_with_root_stays_in_its_drive() {
        let text =
            b"1 0 8:2 /@ / rw - btrfs /dev/sda2 rw\n2 1 8:2 /@boot /boot rw - btrfs /dev/sda2 rw\n";
        let found = plan_text(text, "/home/u");
        assert_eq!(points(&found.drives[0]), ["/", "/boot"]);
        assert_eq!(found.left_out, []);
    }

    #[test]
    fn efi_folders_alone_on_a_drive_leave_the_whole_drive_out() {
        let text = b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n2 1 8:1 / /efi rw - vfat /dev/sda1 rw\n3 1 8:1 / /boot/efi rw - vfat /dev/sda1 rw\n";
        let found = plan_text(text, "/home/u");
        assert_eq!(found.drives.len(), 1);
        assert_eq!(
            left_out(&found),
            [
                ("/efi".into(), "vfat".into(), LeftOutWhy::BootFolder),
                ("/boot/efi".into(), "vfat".into(), LeftOutWhy::BootFolder),
            ]
        );
    }

    #[test]
    fn two_usb_drives_with_one_label_are_two_drives() {
        let found = plan("two-usb.txt", "/home/u");
        assert_eq!(found.drives.len(), 3);
        assert_ne!(found.drives[1].key, found.drives[2].key);
        assert_eq!(roles(&found), [Role::System, Role::Other, Role::Other]);
    }

    #[test]
    fn unknown_file_systems_on_a_device_are_left_out_with_their_type() {
        let found = plan("unusual.txt", "/home/u");
        let named: Vec<_> = left_out(&found)
            .into_iter()
            .map(|(_, fstype, why)| (fstype, why))
            .collect();
        assert_eq!(
            named,
            [
                ("squashfs".to_string(), LeftOutWhy::UnknownFileSystem),
                ("iso9660".to_string(), LeftOutWhy::UnknownFileSystem),
            ]
        );
    }

    #[test]
    fn ntfs_through_a_fuse_driver_is_listed_and_not_measured() {
        let found = plan("unusual.txt", "/home/u");
        assert_eq!(found.drives.len(), 2);
        let ntfs = &found.drives[1];
        assert!(ntfs.unverified);
        assert!(!found.drives[0].unverified);
        assert_eq!(points(ntfs), ["/run/media/u/NTFS"]);
    }

    #[test]
    fn a_mount_that_another_mount_hides_is_not_a_drive() {
        let text = b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n2 1 8:16 / /mnt/x rw - ext4 /dev/sdb rw\n3 1 8:32 / /mnt rw - ext4 /dev/sdc rw\n";
        let found = plan_text(text, "/home/u");
        let sources: Vec<_> = found.drives.iter().flat_map(points).collect();
        assert_eq!(sources, ["/", "/mnt"]);
    }

    #[test]
    fn broken_lines_are_skipped_and_the_rest_is_listed() {
        let found = plan("broken.txt", "/root");
        assert_eq!(roles(&found), [Role::System, Role::Other]);
        assert_eq!(points(&found.drives[1]), ["/home"]);
    }

    #[test]
    fn with_no_drive_holding_root_the_list_is_still_normal() {
        let found = plan("container.txt", "/root");
        assert_eq!(roles(&found), [Role::Other, Role::Other]);
        assert_eq!(found.drives.len(), 2);
    }

    #[test]
    fn space_is_used_available_and_reserved() {
        let space = Space::from_blocks(1000, 400, 300, 4096);
        assert_eq!(
            space,
            Space {
                used: 600 * 4096,
                available: 300 * 4096,
                reserved: 100 * 4096
            }
        );
        // A file system that says more available than free has nothing reserved.
        assert_eq!(Space::from_blocks(10, 4, 6, 512).reserved, 0);
        assert_eq!(Space::from_blocks(u64::MAX, 0, 0, u64::MAX).used, u64::MAX);
    }

    fn with_look(
        listing: Listing,
        look: impl Fn(&Drive) -> Look + Send + Sync + 'static,
    ) -> Listing {
        look_at_drives(listing, Arc::new(look), Duration::from_secs(5))
    }

    fn label(text: &str, usb: bool) -> Look {
        Look {
            facts: Facts {
                label: Some(text.into()),
                usb,
                ..Facts::default()
            },
            space: Some(Space {
                used: 1,
                available: 2,
                reserved: 3,
            }),
        }
    }

    #[test]
    fn names_are_system_disk_home_then_the_label() {
        let found = with_look(plan("home-separate.txt", "/home/u"), |_| {
            label("whatever", false)
        });
        let names: Vec<_> = found.drives.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["System disk", "Home"]);
        let found = with_look(plan("two-usb.txt", "/home/u"), |_| label("PHOTOS", true));
        assert_eq!(found.drives[1].name, "PHOTOS");
        assert_eq!(found.drives[2].name, "PHOTOS");
        assert!(found.drives[1].usb && found.drives[1].answered);
        assert_eq!(
            found.drives[1].space,
            Some(Space {
                used: 1,
                available: 2,
                reserved: 3
            })
        );
    }

    #[test]
    fn a_drive_with_no_label_or_model_is_a_plain_word() {
        let facts = |usb| Look {
            facts: Facts {
                usb,
                ..Facts::default()
            },
            space: None,
        };
        let found = with_look(plan("two-usb.txt", "/home/u"), move |d| {
            facts(d.device == Some((8, 17)))
        });
        assert_eq!(found.drives[1].name, "USB drive");
        assert_eq!(found.drives[2].name, "Drive");
    }

    #[test]
    fn drives_that_do_not_answer_do_not_hold_the_list_up() {
        let text = b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n2 1 8:16 / /a rw - ext4 /dev/sdb rw\n3 1 8:32 / /b rw - ext4 /dev/sdc rw\n4 1 8:48 / /c rw - ext4 /dev/sdd rw\n";
        let started = Instant::now();
        let found = look_at_drives(
            plan_text(text, "/home/u"),
            Arc::new(|drive: &Drive| {
                if drive.role == Role::System {
                    return label("x", false);
                }
                std::thread::sleep(Duration::from_secs(10));
                Look::default()
            }),
            Duration::from_millis(400),
        );
        assert!(
            started.elapsed() < Duration::from_millis(1000),
            "{:?}",
            started.elapsed()
        );
        let answered: Vec<_> = found.drives.iter().map(|d| d.answered).collect();
        assert_eq!(answered, [true, false, false, false]);
        assert_eq!(found.drives[1].name, "Drive");
        assert_eq!(found.drives[1].space, None);
    }

    #[test]
    fn the_real_look_measures_a_mounted_folder() {
        let temp = TempDir::new("drive-look");
        let text = format!(
            "1 0 8:2 / {} rw - ext4 /dev/sda2 rw\n",
            temp.path().display()
        );
        let listing = plan_text(text.as_bytes(), "/home/u");
        let look = system_look(temp.path().join("sys"), temp.path().join("udev"));
        let found = look_at_drives(listing, look, Duration::from_secs(5));
        let drive = &found.drives[0];
        assert!(drive.answered);
        assert!(drive.space.is_some_and(|space| space.available > 0));
        assert!(!drive.usb);
    }
}
