//! `/proc/self/mountinfo`, for the Trash (decision 0022): which mounts to look at. Pure: the caller reads the file.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::path::{Path, PathBuf};

/// One mount: where it is and its file system's type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub point: PathBuf,
    pub fstype: String,
}

/// What the Trash scan does with a mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountKind {
    /// A disk here: looked at.
    Local,
    Network,
    Fuse,
    /// The kernel's own, never holding a user's Trash: not mentioned.
    Pseudo,
    /// Anything else: not looked at, and named.
    Unknown,
}

/// Every mount, in the order they were made; a mount point mounted again keeps only the last, which is the one seen.
/// A line that is not in the kernel's shape is left out.
pub fn parse_mountinfo(_text: &[u8]) -> Vec<Mount> {
    Vec::new()
}

/// Which kind `mount` is.
pub fn mount_kind(_mount: &Mount) -> MountKind {
    MountKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &[u8] = include_bytes!("../../../tests/fixtures/cleaner/mountinfo.txt");

    fn kinds() -> Vec<(String, MountKind)> {
        parse_mountinfo(MOUNTINFO)
            .iter()
            .map(|mount| (mount.point.display().to_string(), mount_kind(mount)))
            .collect()
    }

    #[test]
    fn every_mount_of_the_fixture_has_its_kind() {
        use MountKind::{Fuse, Local, Network, Pseudo, Unknown};
        let expected = [
            ("/proc", Pseudo),
            ("/sys", Pseudo),
            ("/dev", Pseudo),
            ("/sys/kernel/security", Pseudo),
            ("/dev/shm", Pseudo),
            ("/dev/pts", Pseudo),
            ("/run", Pseudo),
            ("/", Local),
            ("/sys/fs/cgroup", Pseudo),
            ("/sys/fs/pstore", Pseudo),
            ("/proc/sys/fs/binfmt_misc", Pseudo),
            ("/dev/hugepages", Pseudo),
            ("/tmp", Local),
            ("/home", Local),
            ("/boot", Local),
            ("/run/user/1000", Pseudo),
            ("/run/user/1000/doc", Fuse),
            ("/mnt/share", Network),
            ("/mnt/win", Network),
            ("/mnt/My Disk", Fuse),
            ("/mnt/usb", Local),
            ("/var/lib/containers/overlay", Unknown),
        ]
        .map(|(point, kind)| (point.to_string(), kind));
        assert_eq!(kinds(), expected);
    }

    #[test]
    fn a_mount_over_a_mount_is_the_one_that_counts() {
        let text = b"1 0 0:1 / /a rw - autofs x rw\n2 0 0:2 / /b rw - ext4 y rw\n3 1 0:3 / /a rw - nfs z rw\n";
        let mounts = parse_mountinfo(text);
        let seen: Vec<_> = mounts
            .iter()
            .map(|m| (m.point.as_path(), m.fstype.as_str()))
            .collect();
        assert_eq!(seen, [(Path::new("/b"), "ext4"), (Path::new("/a"), "nfs")]);
    }

    #[test]
    fn escapes_give_the_bytes_of_the_path() {
        let mounts = parse_mountinfo(b"1 0 0:1 / /a\\040b\\011c\\134d\\012e rw - ext4 x rw\n");
        assert_eq!(mounts[0].point, Path::new("/a b\tc\\d\ne"));
    }

    #[test]
    fn a_line_that_is_not_the_kernels_shape_is_left_out() {
        for line in [
            "",
            "1 0 0:1 /",
            "1 0 0:1 / /a rw shared:1",
            "1 0 0:1 / /a rw -",
            "x 0 0:1 / /a rw - ext4 d rw",
            "1 0 0:1 / relative rw - ext4 d rw",
            "1 0 0:1 / /a\\04 rw - ext4 d rw",
            "1 0 0:1 / /a\\999 rw - ext4 d rw",
        ] {
            assert_eq!(parse_mountinfo(line.as_bytes()), [], "{line:?}");
        }
    }
}
