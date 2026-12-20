//! Is the drive still there? (decision 0023, item 7, and the human's rules of 18 Dec 2026.) A scan is complete only
//! if its mount **and** its block device are both still there afterwards. The check goes **by path**, with a fresh
//! look, never through a handle that is still open: a handle to a pulled drive can keep answering.
//!
//! The machine is a trait so the tests can make a drive disappear; [`RealMachine`] is the one the app uses.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, StatxFlags, openat2, statx};
use tidewise_scan::{MountId, Scan};

use crate::block_device::{DevNumber, block_rdev, whole_disks};
use crate::mountinfo::MountDetails;

/// What the checks ask of the machine. Every answer is a fresh look.
pub trait Machine: Send + Sync {
    /// The mount point as an open folder, no link followed on the way.
    fn open_folder(&self, point: &Path) -> io::Result<OwnedFd>;
    /// What the path says its mount is, looked at now by path: the plain mount ID (the number in mountinfo) and the
    /// unique one when the kernel gives it. `None` when the path cannot be looked at.
    fn mount_ids(&self, point: &Path) -> Option<(u64, Option<u64>)>;
    /// The number of the block device at a path, looked at now.
    fn device_at(&self, source: &Path) -> Option<DevNumber>;
    /// Does the kernel still know this device?
    fn device_known(&self, device: DevNumber) -> bool;
    /// The whole disks under a device.
    fn disks_below(&self, device: DevNumber) -> Vec<DevNumber>;
}

/// The machine this program runs on.
pub struct RealMachine {
    /// `/sys`, or a made-up tree in the tests.
    pub sys: PathBuf,
}

impl Machine for RealMachine {
    fn open_folder(&self, point: &Path) -> io::Result<OwnedFd> {
        openat2(
            CWD,
            point,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_SYMLINKS,
        )
        .map_err(io::Error::from)
    }

    fn mount_ids(&self, point: &Path) -> Option<(u64, Option<u64>)> {
        // The kernel answers with one of the two kinds at a time, so there are two looks.
        let plain = statx(CWD, point, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID).ok()?;
        if plain.stx_mask & STATX_MNT_ID == 0 {
            return None;
        }
        let unique = statx(
            CWD,
            point,
            AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::from_bits_retain(STATX_MNT_ID_UNIQUE),
        )
        .ok()
        .filter(|found| found.stx_mask & STATX_MNT_ID_UNIQUE != 0)
        .map(|found| found.stx_mnt_id);
        Some((plain.stx_mnt_id, unique))
    }

    fn device_at(&self, source: &Path) -> Option<DevNumber> {
        block_rdev(source)
    }

    fn device_known(&self, device: DevNumber) -> bool {
        self.sys
            .join("dev/block")
            .join(format!("{}:{}", device.0, device.1))
            .exists()
    }

    fn disks_below(&self, device: DevNumber) -> Vec<DevNumber> {
        whole_disks(&self.sys, device)
    }
}

/// `STATX_MNT_ID` (Linux 5.8) and `STATX_MNT_ID_UNIQUE` (Linux 6.8), as `crates/scan` has them.
const STATX_MNT_ID: u32 = 0x1000;
const STATX_MNT_ID_UNIQUE: u32 = 0x4000;

/// At the start: the mount at the path is the one mountinfo listed.
pub fn is_the_listed_mount(machine: &dyn Machine, mount: &MountDetails) -> bool {
    machine
        .mount_ids(&mount.mount.point)
        .is_some_and(|(plain, _)| plain == mount.id)
}

/// A folder or a file that vanished is the sign of a pulled drive that gives only `ENOENT`: the check is made again.
pub fn needs_second_look(scan: &Scan) -> bool {
    scan.vanished_folders > 0 || scan.vanished_files > 0
}

/// What a look at a drive found missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    There,
    /// The mount at the path is not the one that was scanned; the block device is still there.
    MountGone,
    /// The block device, or a disk below it, vanished (whatever the mount says).
    DeviceGone,
}

/// Like [`still_there`], but says which of the two is missing. The device wins when both are.
pub fn presence(
    machine: &dyn Machine,
    mount: &MountDetails,
    device: Option<DevNumber>,
    disks: &[DevNumber],
    scan: &Scan,
) -> Presence {
    let look = || {
        if !device_present(machine, mount, device, disks) {
            return Presence::DeviceGone;
        }
        let Some((plain, unique)) = machine.mount_ids(&mount.mount.point) else {
            return Presence::MountGone;
        };
        let same_mount = plain == mount.id
            && match scan.mount_id {
                MountId::Unique(used) => unique == Some(used),
                MountId::Plain(used) => plain == used,
            };
        if same_mount {
            Presence::There
        } else {
            Presence::MountGone
        }
    };
    match look() {
        Presence::There if needs_second_look(scan) => look(),
        found => found,
    }
}

/// Is the block device behind `mount`'s source still there, known to the kernel with every disk below it? A drive with
/// no block device has nothing to lose here.
pub fn device_present(
    machine: &dyn Machine,
    mount: &MountDetails,
    device: Option<DevNumber>,
    disks: &[DevNumber],
) -> bool {
    device.is_none_or(|device| {
        machine.device_at(Path::new(&mount.mount.source)) == Some(device)
            && machine.device_known(device)
            && disks.iter().all(|disk| machine.device_known(*disk))
    })
}

/// After the scan: the mount at the path still has the ID the scan used (and mountinfo's), the block device behind its
/// source is still the same one and the kernel still knows it and every disk below it. A drive with no block device
/// is judged by its mount alone.
pub fn still_there(
    machine: &dyn Machine,
    mount: &MountDetails,
    device: Option<DevNumber>,
    disks: &[DevNumber],
    scan: &Scan,
) -> bool {
    presence(machine, mount, device, disks, scan) == Presence::There
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::Mutex;

    use tidewise_scan::{Ended, MountId, Size};

    use super::*;
    use crate::mountinfo::Mount;
    use crate::testing::TempDir;

    /// A machine that answers what the test says, and writes down what it was asked.
    struct Fake {
        /// The answers to `mount_ids`, one per call; the last one is repeated.
        ids: Vec<Option<(u64, Option<u64>)>>,
        device: Option<DevNumber>,
        known: HashSet<DevNumber>,
        asked: Mutex<Vec<PathBuf>>,
    }

    impl Fake {
        fn new(ids: Vec<Option<(u64, Option<u64>)>>) -> Self {
            Self {
                ids,
                device: Some((8, 1)),
                known: [(8, 1), (8, 0)].into(),
                asked: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    impl Machine for Fake {
        fn open_folder(&self, _point: &Path) -> io::Result<OwnedFd> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        fn mount_ids(&self, point: &Path) -> Option<(u64, Option<u64>)> {
            let mut asked = self.asked.lock().unwrap();
            asked.push(point.to_path_buf());
            *self.ids.get(asked.len() - 1).or(self.ids.last())?
        }

        fn device_at(&self, _source: &Path) -> Option<DevNumber> {
            self.device
        }

        fn device_known(&self, device: DevNumber) -> bool {
            self.known.contains(&device)
        }

        fn disks_below(&self, _device: DevNumber) -> Vec<DevNumber> {
            vec![(8, 0)]
        }
    }

    fn mount(id: u64) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: "/run/media/u/STICK".into(),
                fstype: "ext4".into(),
                source: "/dev/sdb1".into(),
            },
            id,
            parent_id: 1,
            device: (8, 17),
            root: "/".into(),
        }
    }

    fn scan(mount_id: MountId, vanished_folders: u64, vanished_files: u64) -> Scan {
        Scan {
            mount_id,
            folders: Vec::new(),
            watched: Vec::new(),
            counted: Size::default(),
            looked: 0,
            ended: Ended::Whole,
            other_mounts: 0,
            skipped: 0,
            changed: 0,
            vanished_folders,
            vanished_files,
            io_errors: 0,
            other_errors: 0,
            unreadable: 0,
            unreadable_list: Vec::new(),
            largest: Default::default(),
        }
    }

    fn there(machine: &Fake, scan: &Scan) -> bool {
        still_there(machine, &mount(50), Some((8, 1)), &[(8, 0)], scan)
    }

    #[test]
    fn the_listed_mount_is_the_one_at_the_path() {
        assert!(is_the_listed_mount(
            &Fake::new(vec![Some((50, Some(900)))]),
            &mount(50)
        ));
        assert!(!is_the_listed_mount(
            &Fake::new(vec![Some((51, None))]),
            &mount(50)
        ));
        assert!(!is_the_listed_mount(&Fake::new(vec![None]), &mount(50)));
    }

    #[test]
    fn everything_the_same_is_still_there_and_the_path_was_asked() {
        let machine = Fake::new(vec![Some((50, Some(900)))]);
        assert!(there(&machine, &scan(MountId::Unique(900), 0, 0)));
        assert_eq!(
            *machine.asked.lock().unwrap(),
            [PathBuf::from("/run/media/u/STICK")]
        );
    }

    #[test]
    fn a_scan_with_only_the_plain_id_is_judged_on_the_plain_id() {
        let machine = Fake::new(vec![Some((50, None))]);
        assert!(there(&machine, &scan(MountId::Plain(50), 0, 0)));
        assert!(!there(
            &Fake::new(vec![Some((51, None))]),
            &scan(MountId::Plain(50), 0, 0)
        ));
    }

    #[test]
    fn another_mount_at_the_path_is_gone_even_if_the_plain_id_was_reused() {
        let reused = Fake::new(vec![Some((50, Some(901)))]);
        assert!(!there(&reused, &scan(MountId::Unique(900), 0, 0)));
        let other = Fake::new(vec![Some((77, Some(900)))]);
        assert!(!there(&other, &scan(MountId::Unique(900), 0, 0)));
    }

    #[test]
    fn a_path_that_cannot_be_looked_at_is_gone() {
        assert!(!there(
            &Fake::new(vec![None]),
            &scan(MountId::Unique(900), 0, 0)
        ));
    }

    #[test]
    fn a_block_device_that_changed_or_vanished_is_gone() {
        let ids = vec![Some((50, Some(900)))];
        let mut machine = Fake::new(ids.clone());
        machine.device = None;
        assert!(!there(&machine, &scan(MountId::Unique(900), 0, 0)));
        let mut machine = Fake::new(ids);
        machine.device = Some((8, 33));
        assert!(!there(&machine, &scan(MountId::Unique(900), 0, 0)));
    }

    #[test]
    fn a_device_or_disk_the_kernel_forgot_is_gone() {
        let ids = vec![Some((50, Some(900)))];
        let mut machine = Fake::new(ids.clone());
        machine.known.remove(&(8, 1));
        assert!(!there(&machine, &scan(MountId::Unique(900), 0, 0)));
        // An encrypted device stays while the disk under it is pulled.
        let mut machine = Fake::new(ids);
        machine.known.remove(&(8, 0));
        assert!(!there(&machine, &scan(MountId::Unique(900), 0, 0)));
    }

    #[test]
    fn a_drive_with_no_block_device_is_judged_by_its_mount_alone() {
        let mut machine = Fake::new(vec![Some((50, Some(900)))]);
        machine.device = None;
        machine.known.clear();
        assert!(still_there(
            &machine,
            &mount(50),
            None,
            &[],
            &scan(MountId::Unique(900), 0, 0)
        ));
    }

    #[test]
    fn a_vanished_folder_or_file_runs_the_check_again() {
        let ok = Some((50, Some(900)));
        for (folders, files) in [(1, 0), (0, 1), (3, 4)] {
            let machine = Fake::new(vec![ok]);
            assert!(there(&machine, &scan(MountId::Unique(900), folders, files)));
            assert_eq!(machine.calls(), 2, "{folders} {files}");
        }
        let machine = Fake::new(vec![ok]);
        assert!(there(&machine, &scan(MountId::Unique(900), 0, 0)));
        assert_eq!(machine.calls(), 1);
    }

    #[test]
    fn a_drive_pulled_during_the_second_look_is_gone() {
        let machine = Fake::new(vec![Some((50, Some(900))), None]);
        assert!(!there(&machine, &scan(MountId::Unique(900), 1, 0)));
        assert_eq!(machine.calls(), 2);
    }

    #[test]
    fn only_vanished_things_ask_for_a_second_look() {
        assert!(!needs_second_look(&scan(MountId::Unique(1), 0, 0)));
        assert!(needs_second_look(&scan(MountId::Unique(1), 1, 0)));
        assert!(needs_second_look(&scan(MountId::Unique(1), 0, 1)));
        let mut other = scan(MountId::Unique(1), 0, 0);
        other.io_errors = 5;
        other.unreadable = 5;
        assert!(!needs_second_look(&other));
    }

    #[test]
    fn presence_says_which_of_the_two_is_missing() {
        let ok = Some((50, Some(900)));
        let moved = Some((77, Some(900)));
        let unique = scan(MountId::Unique(900), 0, 0);
        let p = |machine: &Fake| presence(machine, &mount(50), Some((8, 1)), &[(8, 0)], &unique);
        assert_eq!(p(&Fake::new(vec![ok])), Presence::There);
        assert_eq!(p(&Fake::new(vec![moved])), Presence::MountGone);
        assert_eq!(p(&Fake::new(vec![None])), Presence::MountGone);
        let mut no_device = Fake::new(vec![ok]);
        no_device.device = None;
        assert_eq!(p(&no_device), Presence::DeviceGone);
        // Both missing: the device is what makes the drive gone.
        let mut both = Fake::new(vec![moved]);
        both.known.remove(&(8, 0));
        assert_eq!(p(&both), Presence::DeviceGone);
    }

    #[test]
    fn the_device_alone_can_be_asked_about() {
        let machine = Fake::new(vec![None]);
        assert!(device_present(
            &machine,
            &mount(50),
            Some((8, 1)),
            &[(8, 0)]
        ));
        assert!(device_present(&machine, &mount(50), None, &[]));
        let mut gone = Fake::new(vec![None]);
        gone.known.remove(&(8, 1));
        assert!(!device_present(&gone, &mount(50), Some((8, 1)), &[]));
        assert_eq!(machine.calls(), 0, "the mount is not looked at");
    }

    #[test]
    fn the_real_machine_opens_a_folder_and_reads_its_mount() {
        use std::os::fd::AsRawFd;
        let temp = TempDir::new("machine");
        let machine = RealMachine {
            sys: temp.path().join("sys"),
        };
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let handle = machine.open_folder(&folder).unwrap();
        assert!(handle.as_raw_fd() >= 0);
        let (plain, unique) = machine.mount_ids(&folder).unwrap();
        assert!(plain > 0);
        // The unique ID, where the kernel has it, is never the plain one's number space.
        assert!(unique.is_none_or(|unique| unique > 0));
        assert_eq!(machine.mount_ids(&temp.path().join("missing")), None);
    }

    #[test]
    fn the_real_machine_follows_no_link_and_says_what_is_missing() {
        let temp = TempDir::new("machine");
        let machine = RealMachine {
            sys: temp.path().join("sys"),
        };
        let (folder, link) = (temp.path().join("folder"), temp.path().join("link"));
        fs::create_dir(&folder).unwrap();
        symlink(&folder, &link).unwrap();
        assert!(machine.open_folder(&link).is_err());
        assert_eq!(
            machine
                .open_folder(&temp.path().join("missing"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        // A plain file and a character device are no block device.
        let file = temp.path().join("file");
        fs::write(&file, b"x").unwrap();
        assert_eq!(machine.device_at(&file), None);
        assert_eq!(machine.device_at(Path::new("/dev/null")), None);
    }

    #[test]
    fn the_real_machine_knows_a_device_by_sysfs() {
        let temp = TempDir::new("machine");
        let sys = temp.path().join("sys");
        fs::create_dir_all(sys.join("dev/block")).unwrap();
        fs::create_dir_all(temp.path().join("dev8")).unwrap();
        symlink(temp.path().join("dev8"), sys.join("dev/block/8:1")).unwrap();
        let machine = RealMachine { sys };
        assert!(machine.device_known((8, 1)));
        assert!(!machine.device_known((8, 2)));
    }
}
