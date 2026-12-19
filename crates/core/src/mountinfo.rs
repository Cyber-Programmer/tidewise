//! `/proc/self/mountinfo`, for the Trash (decision 0022): which mounts to look at. Pure: the caller reads the file.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// One mount: where it is, its file system's type and what it is mounted from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub point: PathBuf,
    pub fstype: String,
    /// A device path, or whatever word the file system gives (`tmpfs`, `server:/share`).
    pub source: OsString,
}

/// A mount with what Storage needs besides it (decision 0023): the mount's number, the mount it is on, the device
/// number the kernel shows, and the folder of the file system that is mounted (not always its top).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountDetails {
    pub mount: Mount,
    pub id: u64,
    pub parent_id: u64,
    /// `major:minor` as mountinfo shows it. btrfs shows an anonymous number here, so it names no disk.
    pub device: (u32, u32),
    /// The folder of the file system that is mounted: `/` for a whole file system, `/sub-b` for a subvolume or a bind
    /// mount of a subfolder.
    pub root: PathBuf,
}

/// Every well-formed line, in the kernel's order and with nothing left out for being covered. A line whose device
/// number or root cannot be read is left out.
pub fn parse_mount_details(text: &[u8]) -> Vec<MountDetails> {
    text.split(|&byte| byte == b'\n')
        .filter_map(details_line)
        .collect()
}

/// The mounts that can be reached at their own path: one that is covered by a later mount (at its own path or at a
/// folder above it, the mount it was made on excepted) shows nothing of itself.
pub fn reachable(all: Vec<MountDetails>) -> Vec<MountDetails> {
    let parents: HashMap<u64, u64> = all.iter().map(|d| (d.id, d.parent_id)).collect();
    // Is `id` on `ancestor`, however many mounts up? The walk is capped: a loop in broken input ends it.
    let made_on = |id: u64, ancestor: u64| {
        let mut at = id;
        for _ in 0..all.len() {
            match parents.get(&at) {
                Some(&parent) if parent == ancestor => return true,
                Some(&parent) if parent != at => at = parent,
                _ => return false,
            }
        }
        false
    };
    let covered: Vec<bool> = all
        .iter()
        .enumerate()
        .map(|(index, mount)| {
            all.iter().skip(index + 1).any(|later| {
                mount.mount.point.starts_with(&later.mount.point) && !made_on(mount.id, later.id)
            })
        })
        .collect();
    all.into_iter()
        .zip(covered)
        .filter_map(|(mount, covered)| (!covered).then_some(mount))
        .collect()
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
pub fn parse_mountinfo(text: &[u8]) -> Vec<Mount> {
    let mounts: Vec<Mount> = text.split(|&byte| byte == b'\n').filter_map(line).collect();
    let mut seen = HashSet::new();
    let mut kept: Vec<Mount> = mounts
        .into_iter()
        .rev()
        .filter(|mount| seen.insert(mount.point.clone()))
        .collect();
    kept.reverse();
    kept
}

/// The words of a line that both readers use.
struct Words<'a> {
    id: &'a [u8],
    parent: &'a [u8],
    device: &'a [u8],
    root: &'a [u8],
    point: PathBuf,
    fstype: String,
    source: OsString,
}

/// `36 35 98:0 /root /point options [optional fields] - fstype source super-options`.
fn words(line: &[u8]) -> Option<Words<'_>> {
    let mut words = line.split(|&byte| byte == b' ');
    let number = |word: &[u8]| !word.is_empty() && word.iter().all(u8::is_ascii_digit);
    let (id, parent) = (words.next()?, words.next()?);
    if !number(id) || !number(parent) {
        return None;
    }
    let (device, root) = (words.next()?, words.next()?);
    let point = PathBuf::from(OsString::from_vec(unescape(words.next()?)?));
    if !point.is_absolute() {
        return None;
    }
    let _options = words.next()?;
    words.find(|word| *word == b"-")?;
    let fstype = std::str::from_utf8(words.next()?).ok()?;
    // The super options follow.
    let source = OsString::from_vec(unescape(words.next()?)?);
    Some(Words {
        id,
        parent,
        device,
        root,
        point,
        fstype: fstype.to_string(),
        source,
    })
}

fn line(line: &[u8]) -> Option<Mount> {
    let found = words(line)?;
    Some(Mount {
        source: found.source,
        point: found.point,
        fstype: found.fstype,
    })
}

fn details_line(text: &[u8]) -> Option<MountDetails> {
    let found = words(text)?;
    let number = |word: &[u8]| std::str::from_utf8(word).ok()?.parse::<u64>().ok();
    let (major, minor) = {
        let mut parts = found.device.split(|&byte| byte == b':');
        let (major, minor) = (parts.next()?, parts.next()?);
        let plain = |word: &[u8]| !word.is_empty() && word.iter().all(u8::is_ascii_digit);
        if parts.next().is_some() || !plain(major) || !plain(minor) {
            return None;
        }
        (
            u32::try_from(number(major)?).ok()?,
            u32::try_from(number(minor)?).ok()?,
        )
    };
    let root = PathBuf::from(OsString::from_vec(unescape(found.root)?));
    if !root.is_absolute() {
        return None;
    }
    Some(MountDetails {
        id: number(found.id)?,
        parent_id: number(found.parent)?,
        device: (major, minor),
        root,
        mount: Mount {
            source: found.source,
            point: found.point,
            fstype: found.fstype,
        },
    })
}

/// The kernel writes space, tab, newline and backslash as `\` and three octal digits.
fn unescape(word: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(word.len());
    let mut rest = word;
    while let Some((&first, after)) = rest.split_first() {
        if first != b'\\' {
            bytes.push(first);
            rest = after;
            continue;
        }
        let (digits, after) = after.split_at_checked(3)?;
        let value = std::str::from_utf8(digits).ok()?;
        if !value.bytes().all(|digit| (b'0'..=b'7').contains(&digit)) {
            return None;
        }
        bytes.push(u8::from_str_radix(value, 8).ok()?);
        rest = after;
    }
    Some(bytes)
}

/// Which kind `mount` is.
pub fn mount_kind(mount: &Mount) -> MountKind {
    let fstype = mount.fstype.as_str();
    let kernels_own = fstype.starts_with("cgroup")
        || matches!(
            fstype,
            "proc"
                | "sysfs"
                | "devtmpfs"
                | "devpts"
                | "securityfs"
                | "debugfs"
                | "tracefs"
                | "bpf"
                | "mqueue"
                | "hugetlbfs"
                | "pstore"
                | "efivarfs"
                | "configfs"
                | "fusectl"
                | "binfmt_misc"
                | "autofs"
        )
        || (fstype == "tmpfs"
            && ["/run", "/dev", "/sys"]
                .iter()
                .any(|folder| mount.point.starts_with(Path::new(folder))));
    if kernels_own {
        MountKind::Pseudo
    } else if fstype == "fuse" || fstype == "fuseblk" || fstype.starts_with("fuse.") {
        MountKind::Fuse
    } else if fstype.starts_with("nfs")
        || matches!(
            fstype,
            "cifs" | "smb3" | "smbfs" | "9p" | "ceph" | "afs" | "ncpfs" | "coda" | "lustre"
        )
    {
        MountKind::Network
    } else if matches!(
        fstype,
        "ext2"
            | "ext3"
            | "ext4"
            | "btrfs"
            | "xfs"
            | "f2fs"
            | "vfat"
            | "exfat"
            | "ntfs3"
            | "jfs"
            | "bcachefs"
            | "zfs"
            | "tmpfs"
    ) {
        MountKind::Local
    } else {
        MountKind::Unknown
    }
}

/// The mount points strictly below `start`, relative to it, for the scanner's `Ask::mount_points`. Give the
/// [`reachable`] table: a covered mount would hide an ordinary folder.
pub fn mount_points_below(table: &[MountDetails], start: &Path) -> Vec<Vec<u8>> {
    table
        .iter()
        .filter_map(|mount| mount.mount.point.strip_prefix(start).ok())
        .filter(|inside| !inside.as_os_str().is_empty())
        .map(|inside| inside.as_os_str().as_bytes().to_vec())
        .collect()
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
    fn the_source_is_kept_with_its_escapes_read() {
        let mounts = parse_mountinfo(b"1 0 0:1 / /a rw shared:1 - ext4 /dev/my\\040disk rw\n");
        assert_eq!(mounts[0].source, "/dev/my disk");
    }

    fn details(text: &str) -> Vec<MountDetails> {
        parse_mount_details(text.as_bytes())
    }

    #[test]
    fn details_carry_the_numbers_the_device_and_the_root() {
        let found = details("36 35 98:7 /sub-b /mnt/b rw - btrfs /dev/sdb rw\n");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].id, found[0].parent_id), (36, 35));
        assert_eq!(found[0].device, (98, 7));
        assert_eq!(found[0].root, Path::new("/sub-b"));
        assert_eq!(found[0].mount.point, Path::new("/mnt/b"));
        assert_eq!(found[0].mount.source, "/dev/sdb");
    }

    #[test]
    fn the_root_has_its_escapes_read() {
        let found = details("1 0 0:1 /a\\040b /x rw - ext4 /dev/sda rw\n");
        assert_eq!(found[0].root, Path::new("/a b"));
    }

    #[test]
    fn a_line_with_no_readable_device_or_root_is_left_out_of_the_details_only() {
        for line in [
            "1 0 x:1 / /a rw - ext4 d rw",
            "1 0 0:y / /a rw - ext4 d rw",
            "1 0 01 / /a rw - ext4 d rw",
            "1 0 0:1 /a\\04 /a rw - ext4 d rw",
        ] {
            assert_eq!(details(line), [], "{line:?}");
        }
        // The Trash's reader does not look at them, and still takes the line.
        assert_eq!(parse_mountinfo(b"1 0 0:y / /a rw - ext4 d rw").len(), 1);
    }

    #[test]
    fn details_keep_a_mount_over_a_mount_both() {
        let found = details("1 0 0:1 / /a rw - ext4 x rw\n2 0 0:2 / /a rw - ext4 y rw\n");
        assert_eq!(found.len(), 2);
    }

    fn points(all: Vec<MountDetails>) -> Vec<String> {
        reachable(all)
            .iter()
            .map(|d| d.mount.point.display().to_string())
            .collect()
    }

    #[test]
    fn a_mount_covered_at_its_own_point_is_not_reachable() {
        let all = details("1 0 0:1 / /a rw - ext4 x rw\n2 0 0:2 / /a rw - ext4 y rw\n");
        assert_eq!(points(all), ["/a"]);
        let all = details("1 0 0:1 / /a rw - ext4 x rw\n2 0 0:2 / /a rw - ext4 y rw\n");
        assert_eq!(reachable(all)[0].id, 2);
    }

    #[test]
    fn a_mount_under_a_folder_that_a_later_mount_covers_is_not_reachable() {
        let all = details(
            "1 0 0:1 / / rw - ext4 r rw\n2 1 0:2 / /a/b rw - ext4 x rw\n3 1 0:3 / /a rw - ext4 y rw\n",
        );
        assert_eq!(points(all), ["/", "/a"]);
    }

    #[test]
    fn a_mount_made_on_the_covering_mount_is_reachable() {
        let all = details(
            "1 0 0:1 / / rw - ext4 r rw\n3 1 0:3 / /a rw - ext4 y rw\n2 3 0:2 / /a/b rw - ext4 x rw\n",
        );
        assert_eq!(points(all), ["/", "/a", "/a/b"]);
    }

    #[test]
    fn a_name_that_only_starts_the_same_is_not_covered() {
        let all = details("1 0 0:1 / /ab rw - ext4 x rw\n2 0 0:2 / /a rw - ext4 y rw\n");
        assert_eq!(points(all), ["/ab", "/a"]);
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

    /// The line of a mount: ID, parent, mount point as mountinfo writes it.
    fn line(id: u64, parent: u64, point: &str) -> String {
        format!("{id} {parent} 0:{id} / {point} rw - ext4 /dev/sd{id} rw\n")
    }

    #[test]
    fn mount_points_below_a_folder_are_relative_and_strictly_below_it() {
        let text = [
            line(1, 0, "/"),
            line(2, 1, "/home"),
            line(3, 2, "/home/u/net"),
            line(4, 2, "/home/u/network"),
            line(5, 1, "/homes"),
        ]
        .concat();
        let mut table = reachable(parse_mount_details(text.as_bytes()));
        table[3].mount.point = PathBuf::from(OsString::from_vec(b"/home/u/n\xff".to_vec()));
        let below = |start: &str| mount_points_below(&table, Path::new(start));
        assert_eq!(below("/home"), [b"u/net".to_vec(), b"u/n\xff".to_vec()]);
        assert_eq!(below("/home/u/net"), Vec::<Vec<u8>>::new());
        assert_eq!(
            below("/"),
            [
                b"home".to_vec(),
                b"home/u/net".to_vec(),
                b"home/u/n\xff".to_vec(),
                b"homes".to_vec()
            ]
        );
    }
}
