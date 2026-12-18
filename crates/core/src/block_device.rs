//! What a drive is called and whether it is a USB one (decision 0023, items 1 and 11), from the kernel's sysfs and
//! udev's own files, with no new dependency. The roots are arguments, so the tests read a made-up tree.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rustix::fs::FileType;

/// `(major, minor)`.
pub type DevNumber = (u32, u32);

/// The longest name Storage shows from outside text (a label is chosen by whoever formatted the stick).
pub const NAME_CHARS: usize = 64;

/// What udev knows about a device: `/run/udev/data/b<major>:<minor>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Udev {
    pub label: Option<String>,
    pub bus: Option<String>,
    pub vendor: Option<String>,
    pub model: Option<String>,
}

/// Where the kernel and udev keep their files (`/sys`, `/run/udev/data`).
pub struct Roots<'a> {
    pub sys: &'a Path,
    pub udev: &'a Path,
}

/// What is known about one device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// The file system's label, cleaned, from the device itself.
    pub label: Option<String>,
    /// Maker and model of the disk below, cleaned.
    pub maker_model: Option<String>,
    /// `ID_BUS=usb`, `removable=1` or a `usb<number>` folder in the sysfs path, on a disk below.
    pub usb: bool,
    /// The whole disks below: itself, the disk of a partition, or what an encrypted or LVM device is made of.
    pub disks: Vec<DevNumber>,
}

/// The `E:KEY=VALUE` lines udev keeps. The first value of a key wins; a line in another shape is ignored.
pub fn parse_udev_data(text: &[u8]) -> Udev {
    let mut udev = Udev::default();
    for line in text.split(|&byte| byte == b'\n') {
        let Some(pair) = line.strip_prefix(b"E:") else {
            continue;
        };
        let mut halves = pair.splitn(2, |&byte| byte == b'=');
        let (Some(key), Some(value)) = (halves.next(), halves.next()) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let slot = match key {
            b"ID_BUS" => &mut udev.bus,
            b"ID_VENDOR" => &mut udev.vendor,
            b"ID_MODEL" => &mut udev.model,
            b"ID_FS_LABEL" => &mut udev.label,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(String::from_utf8_lossy(value).into_owned());
        }
    }
    udev
}

/// `8:0` with a newline after it, as the `dev` file of sysfs has it.
pub fn parse_dev_number(text: &[u8]) -> Option<DevNumber> {
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    let mut parts = text.split(|&byte| byte == b':');
    let (major, minor) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let number = |word: &[u8]| {
        if word.is_empty() || !word.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(word).ok()?.parse::<u32>().ok()
    };
    Some((number(major)?, number(minor)?))
}

/// Text from outside for the screen: control characters and the characters that turn text around out, white space
/// made single, at most [`NAME_CHARS`] characters. `None` when nothing is left.
pub fn clean_text(text: &str) -> Option<String> {
    let mut clean = String::new();
    let mut space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            space = !clean.is_empty();
        } else if character.is_control() || is_format_mark(character) {
            continue;
        } else {
            if space {
                clean.push(' ');
                space = false;
            }
            clean.push(character);
        }
    }
    let clean: String = clean.chars().take(NAME_CHARS).collect();
    let clean = clean.trim_end().to_string();
    (!clean.is_empty()).then_some(clean)
}

/// Zero-width and direction marks: they change how a name reads without being seen.
fn is_format_mark(character: char) -> bool {
    matches!(character, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// The number of the device a mount is made from. `rdev_of` gives the number of the block device at a path (`None`
/// for anything else). A source that is not a path has none. A path that cannot be looked at any more falls back to the
/// number mountinfo shows, unless that is `0:n` (btrfs shows an anonymous one).
pub fn source_device(
    source: &OsStr,
    shown: DevNumber,
    rdev_of: &dyn Fn(&Path) -> Option<DevNumber>,
) -> Option<DevNumber> {
    if !source.as_bytes().starts_with(b"/") {
        return None;
    }
    rdev_of(Path::new(source)).or((shown.0 != 0).then_some(shown))
}

/// The number of the block device at `path`, links followed; `None` for anything that is not one.
pub fn block_rdev(path: &Path) -> Option<DevNumber> {
    let found = rustix::fs::stat(path).ok()?;
    (FileType::from_raw_mode(found.st_mode) == FileType::BlockDevice).then(|| {
        (
            rustix::fs::major(found.st_rdev),
            rustix::fs::minor(found.st_rdev),
        )
    })
}

/// How many devices deep an encrypted or LVM device may sit on others.
const DEPTH: usize = 16;

/// The whole disks under a device: a partition's disk, the disks an encrypted or LVM device is made of (`slaves`),
/// and a disk itself. A device sysfs does not know has none.
pub fn whole_disks(sys: &Path, dev: DevNumber) -> Vec<DevNumber> {
    let (mut found, mut seen) = (Vec::new(), HashSet::new());
    collect(sys, dev, DEPTH, &mut found, &mut seen);
    found
}

fn node(sys: &Path, dev: DevNumber) -> Option<PathBuf> {
    fs::canonicalize(sys.join("dev/block").join(format!("{}:{}", dev.0, dev.1))).ok()
}

fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(cap)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

fn collect(
    sys: &Path,
    dev: DevNumber,
    depth: usize,
    found: &mut Vec<DevNumber>,
    seen: &mut HashSet<DevNumber>,
) {
    if depth == 0 || !seen.insert(dev) {
        return;
    }
    let Some(dir) = node(sys, dev) else {
        return;
    };
    let mut slaves: Vec<_> = fs::read_dir(dir.join("slaves"))
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    if !slaves.is_empty() {
        slaves.sort();
        for slave in slaves {
            if let Some(number) =
                read_capped(&slave.join("dev"), SMALL).and_then(|b| parse_dev_number(&b))
            {
                collect(sys, number, depth - 1, found, seen);
            }
        }
        return;
    }
    let disk = if dir.join("partition").exists() {
        dir.parent()
            .and_then(|parent| read_capped(&parent.join("dev"), SMALL))
            .and_then(|bytes| parse_dev_number(&bytes))
    } else {
        Some(dev)
    };
    if let Some(disk) = disk
        && !found.contains(&disk)
    {
        found.push(disk);
    }
}

/// A sysfs file is a few bytes.
const SMALL: u64 = 256;
/// A udev data file is a few dozen lines.
const UDEV_BYTES: u64 = 64 * 1024;

/// Does the resolved sysfs path of a disk have a folder named `usb<number>`: the controller it hangs on is a USB one,
/// whatever udev says the bus is (0023 item 34 measured that this works).
pub fn has_usb_component(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .as_bytes()
            .strip_prefix(b"usb")
            .is_some_and(|rest| !rest.is_empty() && rest.iter().all(u8::is_ascii_digit))
    })
}

/// Everything known about `dev`.
pub fn device_facts(roots: &Roots<'_>, dev: DevNumber) -> Facts {
    let udev_of = |number: DevNumber| {
        read_capped(
            &roots.udev.join(format!("b{}:{}", number.0, number.1)),
            UDEV_BYTES,
        )
        .map(|bytes| parse_udev_data(&bytes))
        .unwrap_or_default()
    };
    let own = udev_of(dev);
    let disks = whole_disks(roots.sys, dev);
    let removable = |number: DevNumber| {
        node(roots.sys, number)
            .and_then(|dir| read_capped(&dir.join("removable"), SMALL))
            .is_some_and(|bytes| bytes.trim_ascii() == b"1")
    };
    let usb = own.bus.as_deref() == Some("usb")
        || disks.iter().any(|&disk| {
            udev_of(disk).bus.as_deref() == Some("usb")
                || removable(disk)
                || node(roots.sys, disk).is_some_and(|dir| has_usb_component(&dir))
        });
    let maker_model = disks.iter().find_map(|&disk| {
        let sysfs = |name: &str| {
            let dir = node(roots.sys, disk)?;
            let bytes = read_capped(&dir.join("device").join(name), SMALL)?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        let (vendor, model) = (sysfs("vendor"), sysfs("model"));
        let text = if vendor.is_some() || model.is_some() {
            format!(
                "{} {}",
                vendor.unwrap_or_default(),
                model.unwrap_or_default()
            )
        } else {
            let udev = udev_of(disk);
            format!(
                "{} {}",
                udev.vendor.unwrap_or_default().replace('_', " "),
                udev.model.unwrap_or_default().replace('_', " ")
            )
        };
        clean_text(&text)
    });
    Facts {
        label: own.label.as_deref().and_then(clean_text),
        maker_model,
        usb,
        disks,
    }
}

/// The label; else maker and model; else "USB drive" or "Drive".
pub fn plain_name(facts: &Facts) -> String {
    facts
        .label
        .clone()
        .or_else(|| facts.maker_model.clone())
        .unwrap_or_else(|| if facts.usb { "USB drive" } else { "Drive" }.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::testing::TempDir;

    const UDEV: &str = include_str!("../../../tests/fixtures/storage/udev-sysfs.txt");

    /// The udev lines of one disk in the real fixture (`## sdb removable=0 sysfs=...` starts it).
    fn fixture_udev(disk: &str) -> Udev {
        let start = UDEV.find(&format!("## {disk} ")).unwrap_or(0);
        let rest = &UDEV[start..];
        let end = rest[3..].find("\n## ").map_or(rest.len(), |at| at + 3);
        parse_udev_data(&rest.as_bytes()[..end])
    }

    #[test]
    fn udev_gives_the_label_the_bus_the_maker_and_the_model() {
        let text = b"S:disk/by-label/X\nE:ID_BUS=usb\nE:ID_VENDOR=Acme\nE:ID_MODEL=Fast_Stick\nE:ID_FS_LABEL=My_Disk\n";
        let udev = parse_udev_data(text);
        assert_eq!(udev.bus.as_deref(), Some("usb"));
        assert_eq!(udev.vendor.as_deref(), Some("Acme"));
        assert_eq!(udev.model.as_deref(), Some("Fast_Stick"));
        assert_eq!(udev.label.as_deref(), Some("My_Disk"));
    }

    #[test]
    fn the_first_value_of_a_key_wins_and_odd_lines_are_ignored() {
        let text = b"E:ID_BUS=usb\nE:ID_BUS=ata\nE:ID_FS_LABEL\nE:=x\nnonsense\nE:ID_VENDOR=\n";
        let udev = parse_udev_data(text);
        assert_eq!(udev.bus.as_deref(), Some("usb"));
        assert_eq!((udev.label, udev.vendor), (None, None));
    }

    #[test]
    fn bytes_that_are_not_text_do_not_stop_the_reading() {
        let udev = parse_udev_data(b"E:ID_FS_LABEL=a\xff\xfeb\nE:ID_BUS=usb\n");
        assert_eq!(udev.bus.as_deref(), Some("usb"));
        assert!(udev.label.is_some());
    }

    #[test]
    fn the_fixture_disks_say_what_they_are() {
        let sda = fixture_udev("sda");
        assert_eq!(
            (sda.bus.as_deref(), sda.label.as_deref()),
            (Some("usb"), Some("DRIVEVFAT"))
        );
        let sdb = fixture_udev("sdb");
        assert_eq!(sdb.label.as_deref(), Some("drive-btrfs"));
        assert_eq!(fixture_udev("vda"), Udev::default());
    }

    #[test]
    fn a_device_number_is_two_plain_numbers() {
        assert_eq!(parse_dev_number(b"8:0\n"), Some((8, 0)));
        assert_eq!(parse_dev_number(b"259:12"), Some((259, 12)));
        for bad in [
            "",
            "8",
            "8:",
            ":0",
            "8:0:1",
            "a:b",
            " 8:0",
            "8: 0",
            "-1:0",
            "99999999999:0",
            "8:0 x",
        ] {
            assert_eq!(parse_dev_number(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn text_from_outside_is_made_safe_to_show() {
        assert_eq!(clean_text("  My \t Disk\n").as_deref(), Some("My Disk"));
        assert_eq!(
            clean_text("a\u{0}b\u{7}c\u{1b}[31m").as_deref(),
            Some("abc[31m")
        );
        assert_eq!(clean_text("\n\t "), None);
        assert_eq!(clean_text(""), None);
        let long = "é".repeat(NAME_CHARS + 20);
        assert_eq!(
            clean_text(&long).map(|text| text.chars().count()),
            Some(NAME_CHARS)
        );
    }

    fn rdev_of(known: &[(&'static str, DevNumber)]) -> impl Fn(&Path) -> Option<DevNumber> {
        let known: Vec<_> = known.to_vec();
        move |path| {
            known
                .iter()
                .find(|(name, _)| Path::new(name) == path)
                .map(|(_, dev)| *dev)
        }
    }

    #[test]
    fn a_btrfs_source_gives_the_real_number_not_the_anonymous_one() {
        let found = source_device(
            OsStr::new("/dev/sdb"),
            (0, 51),
            &rdev_of(&[("/dev/sdb", (8, 16))]),
        );
        assert_eq!(found, Some((8, 16)));
    }

    #[test]
    fn a_device_that_cannot_be_looked_at_falls_back_on_mountinfo_unless_it_is_anonymous() {
        let none = rdev_of(&[]);
        assert_eq!(
            source_device(OsStr::new("/dev/sda1"), (8, 1), &none),
            Some((8, 1))
        );
        assert_eq!(source_device(OsStr::new("/dev/sda1"), (0, 51), &none), None);
    }

    #[test]
    fn a_source_that_is_not_a_path_has_no_number() {
        let any = rdev_of(&[("tmpfs", (1, 1))]);
        assert_eq!(source_device(OsStr::new("tmpfs"), (8, 1), &any), None);
        assert_eq!(
            source_device(OsStr::new("server:/share"), (0, 40), &any),
            None
        );
    }

    #[test]
    fn only_a_block_device_has_a_number_of_its_own() {
        let temp = TempDir::new("rdev");
        let file = temp.path().join("plain");
        fs::write(&file, b"x").unwrap();
        assert_eq!(block_rdev(&file), None);
        assert_eq!(block_rdev(temp.path()), None);
        assert_eq!(block_rdev(Path::new("/dev/null")), None);
        assert_eq!(block_rdev(&temp.path().join("missing")), None);
    }

    /// A made-up sysfs under `root`: a device node with its `dev` file and the link `dev/block/M:m` to it.
    fn node(root: &Path, name: &str, dev: DevNumber, partition: bool) -> PathBuf {
        let dir = root.join("devices").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dev"), format!("{}:{}\n", dev.0, dev.1)).unwrap();
        if partition {
            fs::write(dir.join("partition"), "1\n").unwrap();
        }
        let block = root.join("dev/block");
        fs::create_dir_all(&block).unwrap();
        symlink(&dir, block.join(format!("{}:{}", dev.0, dev.1))).unwrap();
        dir
    }

    fn slave(of: &Path, node: &Path) {
        let slaves = of.join("slaves");
        fs::create_dir_all(&slaves).unwrap();
        symlink(node, slaves.join(node.file_name().unwrap())).unwrap();
    }

    #[test]
    fn a_whole_disk_is_its_own() {
        let sys = TempDir::new("sys");
        node(sys.path(), "sda", (8, 0), false);
        assert_eq!(whole_disks(sys.path(), (8, 0)), [(8, 0)]);
    }

    #[test]
    fn a_partition_belongs_to_the_disk_above_it() {
        let sys = TempDir::new("sys");
        let disk = node(sys.path(), "nvme0n1", (259, 0), false);
        let part = disk.join("nvme0n1p2");
        fs::create_dir_all(&part).unwrap();
        fs::write(part.join("dev"), "259:2\n").unwrap();
        fs::write(part.join("partition"), "2\n").unwrap();
        symlink(&part, sys.path().join("dev/block/259:2")).unwrap();
        assert_eq!(whole_disks(sys.path(), (259, 2)), [(259, 0)]);
    }

    #[test]
    fn an_encrypted_device_is_the_disk_it_sits_on() {
        let sys = TempDir::new("sys");
        let disk = node(sys.path(), "sdc", (8, 32), false);
        let part = disk.join("sdc1");
        fs::create_dir_all(&part).unwrap();
        fs::write(part.join("dev"), "8:33\n").unwrap();
        fs::write(part.join("partition"), "1\n").unwrap();
        symlink(&part, sys.path().join("dev/block/8:33")).unwrap();
        let dm = node(sys.path(), "dm-0", (254, 0), false);
        slave(&dm, &part);
        assert_eq!(whole_disks(sys.path(), (254, 0)), [(8, 32)]);
    }

    #[test]
    fn lvm_over_two_disks_is_both_and_each_is_listed_once() {
        let sys = TempDir::new("sys");
        let a = node(sys.path(), "sda", (8, 0), false);
        let b = node(sys.path(), "sdb", (8, 16), false);
        let dm = node(sys.path(), "dm-0", (254, 0), false);
        slave(&dm, &a);
        slave(&dm, &b);
        let top = node(sys.path(), "dm-1", (254, 1), false);
        slave(&top, &dm);
        slave(&top, &a);
        assert_eq!(whole_disks(sys.path(), (254, 1)), [(8, 0), (8, 16)]);
    }

    #[test]
    fn slaves_that_loop_end_and_an_unknown_device_has_no_disk() {
        let sys = TempDir::new("sys");
        let a = node(sys.path(), "dm-0", (254, 0), false);
        let b = node(sys.path(), "dm-1", (254, 1), false);
        slave(&a, &b);
        slave(&b, &a);
        assert_eq!(whole_disks(sys.path(), (254, 0)), []);
        assert_eq!(whole_disks(sys.path(), (7, 7)), []);
    }

    /// A disk with the files a USB stick has.
    fn stick(sys: &Path, udev: &Path, label: Option<&str>) -> (PathBuf, DevNumber) {
        let disk = node(sys, "sdz", (8, 80), false);
        fs::create_dir_all(disk.join("device")).unwrap();
        fs::write(disk.join("device/vendor"), "Acme    \n").unwrap();
        fs::write(disk.join("device/model"), "Fast Stick      \n").unwrap();
        fs::write(disk.join("removable"), "0\n").unwrap();
        fs::create_dir_all(udev).unwrap();
        let mut text = "E:ID_BUS=usb\n".to_string();
        if let Some(label) = label {
            text += &format!("E:ID_FS_LABEL={label}\n");
        }
        fs::write(udev.join("b8:80"), text).unwrap();
        (disk, (8, 80))
    }

    #[test]
    fn a_usb_disk_that_says_it_is_not_removable_is_still_usb() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let (_disk, dev) = stick(&sys, &udev, Some("PHOTOS"));
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            dev,
        );
        assert!(facts.usb);
        assert_eq!(facts.label.as_deref(), Some("PHOTOS"));
        assert_eq!(facts.maker_model.as_deref(), Some("Acme Fast Stick"));
        assert_eq!(facts.disks, [(8, 80)]);
    }

    #[test]
    fn a_removable_disk_is_usb_with_no_udev_at_all() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let disk = node(&sys, "sdy", (8, 64), false);
        fs::write(disk.join("removable"), "1\n").unwrap();
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            (8, 64),
        );
        assert!(facts.usb);
        assert_eq!((facts.label, facts.maker_model), (None, None));
    }

    #[test]
    fn a_folder_named_usb_and_a_number_marks_a_usb_path() {
        for yes in [
            "/sys/devices/pci0000:00/0000:02:00.0/usb2/2-4/2-4:1.0/host6/block/sda",
            "usb1/x",
            "/a/usb10/b",
        ] {
            assert!(has_usb_component(Path::new(yes)), "{yes}");
        }
        for no in [
            "/sys/devices/pci0000:00/0000:00:06.0/nvme/nvme0/nvme0n1",
            "/a/usb/b",
            "/a/usbhid/b",
            "/a/usb2x/b",
            "/a/xusb2/b",
            "/a/usb-2/b",
            "",
        ] {
            assert!(!has_usb_component(Path::new(no)), "{no}");
        }
    }

    /// A disk whose udev data says `ata`, hanging under a USB controller in sysfs (a USB disk box).
    fn ata_disk_under_usb(sys: &Path, udev: &Path) -> (PathBuf, DevNumber) {
        let disk = node(
            sys,
            "pci0000:00/0000:02:00.0/usb2/2-4/2-4:1.0/host6/block/sdq",
            (8, 96),
            false,
        );
        fs::write(disk.join("removable"), "0\n").unwrap();
        fs::create_dir_all(udev).unwrap();
        fs::write(udev.join("b8:96"), "E:ID_BUS=ata\n").unwrap();
        (disk, (8, 96))
    }

    #[test]
    fn a_disk_that_says_ata_under_a_usb_path_is_usb() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let (_disk, dev) = ata_disk_under_usb(&sys, &udev);
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            dev,
        );
        assert!(facts.usb);
        assert_eq!(plain_name(&facts), "USB drive");
    }

    #[test]
    fn it_is_usb_through_an_encrypted_device_too() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let (disk, _) = ata_disk_under_usb(&sys, &udev);
        let part = disk.join("sdq1");
        fs::create_dir_all(&part).unwrap();
        fs::write(part.join("dev"), "8:97\n").unwrap();
        fs::write(part.join("partition"), "1\n").unwrap();
        symlink(&part, sys.join("dev/block/8:97")).unwrap();
        let dm = node(&sys, "virtual/block/dm-0", (254, 0), false);
        slave(&dm, &part);
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            (254, 0),
        );
        assert!(facts.usb);
    }

    #[test]
    fn an_ata_disk_on_a_built_in_path_is_not_usb() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let disk = node(
            &sys,
            "pci0000:00/0000:00:17.0/ata1/host0/block/sdb",
            (8, 16),
            false,
        );
        fs::write(disk.join("removable"), "0\n").unwrap();
        fs::create_dir_all(&udev).unwrap();
        fs::write(udev.join("b8:16"), "E:ID_BUS=ata\n").unwrap();
        assert!(
            !device_facts(
                &Roots {
                    sys: &sys,
                    udev: &udev
                },
                (8, 16)
            )
            .usb
        );
    }

    #[test]
    fn a_built_in_disk_is_not_usb_and_udev_fills_in_a_missing_model() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let disk = node(&sys, "nvme0n1", (259, 0), false);
        fs::write(disk.join("removable"), "0\n").unwrap();
        fs::create_dir_all(&udev).unwrap();
        fs::write(udev.join("b259:0"), "E:ID_MODEL=Samsung_SSD\n").unwrap();
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            (259, 0),
        );
        assert!(!facts.usb);
        assert_eq!(facts.maker_model.as_deref(), Some("Samsung SSD"));
    }

    #[test]
    fn the_label_is_the_devices_own_and_not_the_disks() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let (disk, _) = stick(&sys, &udev, Some("DISKLABEL"));
        let part = disk.join("sdz1");
        fs::create_dir_all(&part).unwrap();
        fs::write(part.join("dev"), "8:81\n").unwrap();
        fs::write(part.join("partition"), "1\n").unwrap();
        symlink(&part, sys.join("dev/block/8:81")).unwrap();
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            (8, 81),
        );
        assert_eq!(facts.label, None);
        assert!(facts.usb);
    }

    #[test]
    fn a_label_with_control_characters_is_cleaned() {
        let temp = TempDir::new("facts");
        let (sys, udev) = (temp.path().join("sys"), temp.path().join("udev"));
        let (_disk, dev) = stick(&sys, &udev, Some("A\u{1b}[31mB"));
        let facts = device_facts(
            &Roots {
                sys: &sys,
                udev: &udev,
            },
            dev,
        );
        assert_eq!(facts.label.as_deref(), Some("A[31mB"));
    }

    #[test]
    fn the_name_is_the_label_then_maker_and_model_then_a_plain_word() {
        let mut facts = Facts {
            label: Some("PHOTOS".into()),
            maker_model: Some("Acme Stick".into()),
            usb: true,
            disks: vec![],
        };
        assert_eq!(plain_name(&facts), "PHOTOS");
        facts.label = None;
        assert_eq!(plain_name(&facts), "Acme Stick");
        facts.maker_model = None;
        assert_eq!(plain_name(&facts), "USB drive");
        facts.usb = false;
        assert_eq!(plain_name(&facts), "Drive");
    }
}
