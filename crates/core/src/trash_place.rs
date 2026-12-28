//! The Trash an item on one mount goes to (WBS 9.6, decision 0023): the home Trash when it is on that mount, else
//! `.Trash/<uid>` when `.Trash` passes the specification's checks, else `.Trash-<uid>`. Every Trash folder is checked as
//! `trash.rs` checks it, on open handles. It can be asked without making anything.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use crate::mountinfo::MountDetails;
use crate::trash_refusal::{Refusal, Why};

/// Where the item is.
pub(crate) struct Ground<'a> {
    /// The open folder of the item's mount.
    pub top: &'a OwnedFd,
    pub point: &'a Path,
    /// The plain mount ID of the item's mount.
    pub mount_id: u64,
    /// The home Trash, its parent with every link followed (`resolve`).
    pub home_trash: Option<PathBuf>,
    pub uid: u32,
}

/// A Trash that can be moved into.
#[derive(Debug)]
pub(crate) struct TrashDir {
    pub path: PathBuf,
    pub files: OwnedFd,
    pub info: OwnedFd,
    /// What `Path=` is relative to; `None` in the home Trash, where it is absolute.
    pub top: Option<PathBuf>,
}

/// The Trash for `ground`. With `make` it is made where missing and always returned; without, nothing is written and
/// `Ok(None)` says that one can be made.
pub(crate) fn find_trash(ground: &Ground<'_>, _make: bool) -> Result<Option<TrashDir>, Refusal> {
    Err(Refusal {
        why: Why::NoTrash,
        path: ground.point.to_path_buf(),
    })
}

/// `path` with every link followed, looking only at what is on a disk here: a link that leads to a network or FUSE mount
/// gives `None` before that mount is touched. What does not exist is added as it is.
pub(crate) fn resolve(_table: &[MountDetails], _path: &Path) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

    use super::*;
    use crate::mountinfo::{Mount, parse_mount_details};
    use crate::testing::TempDir;
    use crate::trash::BadTrash;

    /// A folder that stands for the top of a drive.
    struct Drive {
        temp: TempDir,
    }

    impl Drive {
        fn new() -> Self {
            Self {
                temp: TempDir::new("place"),
            }
        }

        fn root(&self) -> PathBuf {
            fs::canonicalize(self.temp.path()).unwrap()
        }

        fn path(&self, below: &str) -> PathBuf {
            self.root().join(below)
        }

        fn uid(&self) -> u32 {
            fs::metadata(self.temp.path()).unwrap().uid()
        }

        fn folder(&self, below: &str, mode: u32) {
            fs::create_dir_all(self.path(below)).unwrap();
            fs::set_permissions(self.path(below), fs::Permissions::from_mode(mode)).unwrap();
        }

        fn mount_id(&self) -> u64 {
            statx(CWD, self.root(), AtFlags::empty(), StatxFlags::MNT_ID)
                .unwrap()
                .stx_mnt_id
        }

        fn find(&self, home_trash: Option<&str>, uid: u32, make: bool) -> Result<Option<TrashDir>, Refusal> {
            let top: OwnedFd = fs::File::open(self.root()).unwrap().into();
            let point = self.root();
            find_trash(
                &Ground {
                    top: &top,
                    point: &point,
                    mount_id: self.mount_id(),
                    home_trash: home_trash.map(|below| self.path(below)),
                    uid,
                },
                make,
            )
        }

        fn made(&self, home_trash: Option<&str>) -> TrashDir {
            self.find(home_trash, self.uid(), true).unwrap().unwrap()
        }

        fn mode(&self, below: &str) -> u32 {
            fs::symlink_metadata(self.path(below)).unwrap().mode() & 0o7777
        }

        fn refused(&self, why: Why) {
            for make in [false, true] {
                let refusal = self.find(None, self.uid(), make).unwrap_err();
                assert_eq!(refusal.why, why, "make: {make}");
            }
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.root())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }

        fn own(&self) -> String {
            format!(".Trash-{}", self.uid())
        }
    }

    #[test]
    fn a_drive_trash_is_made_with_mode_700_when_none_is_there() {
        let drive = Drive::new();
        let own = drive.own();
        assert!(drive.find(None, drive.uid(), false).unwrap().is_none());
        assert_eq!(drive.names(), Vec::<String>::new(), "asking makes nothing");
        let made = drive.made(None);
        assert_eq!(made.path, drive.path(&own));
        assert_eq!(made.top, Some(drive.root()));
        for folder in ["", "/files", "/info"] {
            assert_eq!(drive.mode(&format!("{own}{folder}")), 0o700, "{folder}");
        }
        // The one made is found again.
        assert!(drive.find(None, drive.uid(), false).unwrap().is_some());
    }

    #[test]
    fn a_sticky_shared_trash_is_used() {
        let drive = Drive::new();
        drive.folder(".Trash", 0o1777);
        let made = drive.made(None);
        assert_eq!(made.path, drive.path(&format!(".Trash/{}", drive.uid())));
        assert_eq!(made.top, Some(drive.root()));
        assert_eq!(drive.names(), [".Trash"]);
    }

    #[test]
    fn a_shared_trash_that_fails_its_checks_is_not_used() {
        let not_sticky = Drive::new();
        not_sticky.folder(".Trash", 0o777);
        assert_eq!(not_sticky.made(None).path, not_sticky.path(&not_sticky.own()));

        let linked = Drive::new();
        linked.folder("elsewhere", 0o1777);
        symlink(linked.path("elsewhere"), linked.path(".Trash")).unwrap();
        assert_eq!(linked.made(None).path, linked.path(&linked.own()));
        assert_eq!(fs::read_dir(linked.path("elsewhere")).unwrap().count(), 0);

        // The person's own folder inside it is a link.
        let inside = Drive::new();
        inside.folder("elsewhere", 0o700);
        inside.folder(".Trash", 0o1777);
        symlink(inside.path("elsewhere"), inside.path(&format!(".Trash/{}", inside.uid()))).unwrap();
        assert_eq!(inside.made(None).path, inside.path(&inside.own()));
        assert_eq!(fs::read_dir(inside.path("elsewhere")).unwrap().count(), 0);
    }

    #[test]
    fn a_bad_drive_trash_is_refused_and_never_replaced() {
        let link = Drive::new();
        link.folder("elsewhere", 0o700);
        symlink(link.path("elsewhere"), link.path(&link.own())).unwrap();
        link.refused(Why::BadTrash(BadTrash::IsALink));

        let file = Drive::new();
        fs::write(file.path(&file.own()), "").unwrap();
        file.refused(Why::BadTrash(BadTrash::NotAFolder));

        for part in ["", "/files", "/info"] {
            let open = Drive::new();
            open.folder(&open.own(), 0o700);
            open.folder(&format!("{}{part}", open.own()), 0o775);
            open.refused(Why::BadTrash(BadTrash::OthersCanWrite));

            if !part.is_empty() {
                let link = Drive::new();
                link.folder("elsewhere", 0o700);
                link.folder(&link.own(), 0o700);
                symlink(link.path("elsewhere"), link.path(&format!("{}{part}", link.own()))).unwrap();
                link.refused(Why::BadTrash(BadTrash::IsALink));
            }
        }
    }

    #[test]
    fn a_trash_of_someone_else_is_refused() {
        let drive = Drive::new();
        let theirs = drive.uid() + 1;
        drive.folder(&format!(".Trash-{theirs}"), 0o700);
        let refusal = drive.find(None, theirs, true).unwrap_err();
        assert_eq!(refusal.why, Why::BadTrash(BadTrash::NotYours));
    }

    #[test]
    fn a_top_folder_the_person_may_not_write_to_has_no_trash() {
        if fs::metadata("/proc/self").unwrap().uid() == 0 {
            return;
        }
        let drive = Drive::new();
        drive.folder("", 0o500);
        drive.refused(Why::NoTrash);
        assert_eq!(drive.names(), Vec::<String>::new());
        drive.folder("", 0o700);
    }

    #[test]
    fn the_home_trash_is_used_on_its_mount_and_made_with_its_parents() {
        let drive = Drive::new();
        let trash = Some("u/.local/share/Trash");
        drive.folder("u", 0o755);
        assert!(drive.find(trash, drive.uid(), false).unwrap().is_none());
        assert_eq!(fs::read_dir(drive.path("u")).unwrap().count(), 0);
        let made = drive.made(trash);
        assert_eq!(made.path, drive.path("u/.local/share/Trash"));
        assert_eq!(made.top, None);
        assert_eq!(drive.mode("u/.local/share/Trash"), 0o700);
        assert_eq!(drive.mode("u/.local/share/Trash/files"), 0o700);
        assert_eq!(drive.names(), ["u"]);
    }

    #[test]
    fn the_home_trash_on_another_mount_is_not_used() {
        let drive = Drive::new();
        // /proc is a mount of its own wherever these tests run.
        let top: OwnedFd = fs::File::open(drive.root()).unwrap().into();
        let point = drive.root();
        let found = find_trash(
            &Ground {
                top: &top,
                point: &point,
                mount_id: drive.mount_id(),
                home_trash: Some("/proc/self/Trash".into()),
                uid: drive.uid(),
            },
            true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(found.path, drive.path(&drive.own()));
    }

    #[test]
    fn a_home_trash_that_fails_its_checks_is_refused_and_no_other_is_made() {
        let drive = Drive::new();
        drive.folder("elsewhere", 0o700);
        symlink(drive.path("elsewhere"), drive.path("Trash")).unwrap();
        let refusal = drive.find(Some("Trash"), drive.uid(), true).unwrap_err();
        assert_eq!(refusal.why, Why::BadTrash(BadTrash::IsALink));
        assert_eq!(drive.names(), ["Trash", "elsewhere"]);
    }

    fn table(network: &Path) -> Vec<MountDetails> {
        let mut table = parse_mount_details(b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n");
        table.push(MountDetails {
            mount: Mount {
                point: network.to_path_buf(),
                fstype: "nfs4".into(),
                source: "server:/share".into(),
            },
            id: 2,
            parent_id: 1,
            device: (0, 50),
            root: "/".into(),
        });
        table
    }

    #[test]
    fn resolving_follows_links_and_keeps_what_is_not_there() {
        let drive = Drive::new();
        drive.folder("real/deep", 0o755);
        symlink("real", drive.path("short")).unwrap();
        symlink(drive.path("short/deep"), drive.path("long")).unwrap();
        let table = table(&drive.path("net"));
        for (from, to) in [
            ("short/deep", "real/deep"),
            ("long", "real/deep"),
            ("long/none/more", "real/deep/none/more"),
        ] {
            assert_eq!(resolve(&table, &drive.path(from)), Some(drive.path(to)), "{from}");
        }
    }

    #[test]
    fn resolving_stops_before_a_network_mount() {
        let drive = Drive::new();
        drive.folder("net/share", 0o755);
        symlink(drive.path("net/share"), drive.path("link")).unwrap();
        let table = table(&drive.path("net"));
        assert_eq!(resolve(&table, &drive.path("link")), None);
        assert_eq!(resolve(&table, &drive.path("net")), None);
    }

    #[test]
    fn resolving_a_loop_ends() {
        let drive = Drive::new();
        symlink(drive.path("b"), drive.path("a")).unwrap();
        symlink(drive.path("a"), drive.path("b")).unwrap();
        assert_eq!(resolve(&table(&drive.path("net")), &drive.path("a/x")), None);
    }
}
