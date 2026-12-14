//! Free space measured before and after a clean, for the "freed" figure on the done card (review 8.1 R-09). The files'
//! own sizes cannot see a snapshot, a reflink or a file still held open; the disk can.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use rustix::fs::statvfs;

use crate::mountinfo::Mount;

/// The free space of every file system under some folders, each counted once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FreeSpace {
    pub pools: BTreeMap<Pool, u64>,
}

/// One pool of space.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pool {
    /// The device a mount names. Two btrfs subvolumes are one pool, though each has its own file system id.
    Device(OsString),
    /// The file system id, for a mount with no device.
    Id(u64),
}

/// The free space now, of the file systems holding `paths`. A path that is not there is left out.
pub fn measure(paths: &[PathBuf], mounts: &[Mount]) -> FreeSpace {
    let mut space = FreeSpace::default();
    for path in paths {
        let Ok(path) = fs::canonicalize(path) else {
            continue;
        };
        let Ok(found) = statvfs(&path) else {
            continue;
        };
        // The deepest mount point above the path is the one it is on.
        let source = mounts
            .iter()
            .filter(|mount| path.starts_with(&mount.point))
            .max_by_key(|mount| mount.point.as_os_str().len())
            .map(|mount| &mount.source);
        let pool = match source {
            Some(source) if source.as_bytes().starts_with(b"/") => Pool::Device(source.clone()),
            _ => Pool::Id(found.f_fsid),
        };
        // `f_bfree`, not `f_bavail`: on a nearly full disk the latter stays at nothing while space is freed.
        let free = found.f_bfree.saturating_mul(found.f_frsize);
        space.pools.entry(pool).or_insert(free);
    }
    space
}

/// The bytes that became free between two measures, over the file systems both saw. A file system that filled up in
/// the meantime counts as nothing, not less.
pub fn freed(before: &FreeSpace, after: &FreeSpace) -> u64 {
    before
        .pools
        .iter()
        .filter_map(|(pool, was)| Some(after.pools.get(pool)?.saturating_sub(*was)))
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::testing::TempDir;

    fn mount(point: &Path, source: &str) -> Mount {
        Mount {
            point: point.to_path_buf(),
            fstype: "ext4".to_string(),
            source: source.into(),
        }
    }

    /// Two folders under one temporary folder, and their canonical paths.
    fn two() -> (TempDir, PathBuf, PathBuf) {
        let temp = TempDir::new("space");
        let root = fs::canonicalize(temp.path()).unwrap();
        for name in ["a", "b"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        (temp, root.join("a"), root.join("b"))
    }

    #[test]
    fn folders_of_one_device_are_counted_once() {
        let (_temp, a, b) = two();
        // As two btrfs subvolumes are mounted: the same device at two places.
        let mounts = [mount(&a, "/dev/sda2"), mount(&b, "/dev/sda2")];
        let space = measure(&[a.clone(), b, a], &mounts);
        assert_eq!(space.pools.len(), 1);
        assert!(space.pools.values().all(|free| *free > 0));
    }

    #[test]
    fn two_devices_are_two_pools_and_the_deepest_mount_is_the_one() {
        let (temp, a, b) = two();
        let root = fs::canonicalize(temp.path()).unwrap();
        let mounts = [mount(&root, "/dev/sda2"), mount(&b, "/dev/sdb1")];
        let space = measure(&[a, b], &mounts);
        let names: Vec<&Pool> = space.pools.keys().collect();
        assert_eq!(
            names,
            [
                &Pool::Device("/dev/sda2".into()),
                &Pool::Device("/dev/sdb1".into())
            ]
        );
    }

    #[test]
    fn a_mount_with_no_device_goes_by_the_file_system_id() {
        let (_temp, a, b) = two();
        let mounts = [mount(&a, "tmpfs"), mount(&b, "tmpfs")];
        let space = measure(&[a, b], &mounts);
        // One real file system under both, whatever the source says.
        assert_eq!(space.pools.len(), 1);
        assert!(matches!(space.pools.keys().next(), Some(Pool::Id(_))));
    }

    #[test]
    fn a_path_that_is_not_there_is_left_out() {
        let space = measure(&[PathBuf::from("/no/such/folder")], &[]);
        assert_eq!(space, FreeSpace::default());
    }

    fn space(pools: &[(u64, u64)]) -> FreeSpace {
        FreeSpace {
            pools: pools
                .iter()
                .map(|&(id, free)| (Pool::Id(id), free))
                .collect(),
        }
    }

    #[test]
    fn what_became_free_is_summed_and_a_fuller_disk_takes_nothing_away() {
        let before = space(&[(1, 100), (2, 50), (3, 10)]);
        let after = space(&[(1, 300), (2, 40), (4, 999)]);
        assert_eq!(freed(&before, &after), 200);
    }
}
