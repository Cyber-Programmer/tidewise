//! Deletes one entry of a folder, as the person, by walking open folder handles (decision 0022, threat T-30).
//!
//! Nothing is reached by path: every look, open and removal names one entry relative to a folder that is already open.
//! A link is removed itself, never followed. Another file system or mount is never entered. What belongs to someone
//! else stays, and so does everything inside a folder that group or others may write to. Anything that does not look
//! as it did a moment ago is left and reported.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsStr;
use std::io;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};

use crate::walk::Place;

/// How many levels of folders are entered below the one being deleted. Each level holds one open handle.
pub const MAX_DEPTH: usize = 256;

/// How many of the entries left behind are named. All of them are counted.
pub const MAX_LEFT_LISTED: usize = 100;

/// Why an entry was left where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Empty, `.`, `..`, or with a `/` or a NUL: never handed to the kernel.
    BadName,
    OtherOwner,
    /// Another file system, or anything mounted there.
    OtherDevice,
    /// A folder that group or others may write to is not entered.
    OthersCanWrite,
    /// Not what was looked at a moment before.
    Changed,
    TooDeep,
    Failed(io::ErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// From the folder the entry is in: the entry's name, then what is below it.
    pub path: PathBuf,
    pub why: Why,
}

/// What one deletion did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deleted {
    /// Removed entries that are neither folders nor links.
    pub files: u64,
    pub folders: u64,
    pub links: u64,
    /// The disk space of what was removed and had no other name.
    pub bytes: u64,
    /// Removed files that another hard link still holds.
    pub hard_linked: u64,
    /// The first `MAX_LEFT_LISTED` of what was left.
    pub left: Vec<Left>,
    pub left_total: u64,
    /// Of those, the ones that belong to someone else.
    pub not_yours: u64,
}

impl Deleted {
    /// Whether nothing was left behind.
    pub fn whole(&self) -> bool {
        self.left_total == 0
    }
}

/// Deletes the entry `name` of the open folder `parent`, with everything under it, within `place`. An entry that is
/// not there is not an error. `tick` is called after each removed file or link.
pub fn delete_entry(
    parent: BorrowedFd<'_>,
    name: &OsStr,
    place: Place,
    tick: &mut dyn FnMut(),
) -> Deleted {
    delete_watched(parent, name, place, tick, &mut |_| {})
}

/// `delete_entry`, with a call between the look at an entry and what is done with it, so that a test can change the
/// entry in that moment.
fn delete_watched(
    _parent: BorrowedFd<'_>,
    _name: &OsStr,
    _place: Place,
    _tick: &mut dyn FnMut(),
    _looked: &mut dyn FnMut(&Path),
) -> Deleted {
    Deleted::default()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    use rustix::fs::{CWD, FileType, Mode, OFlags, mknodat, openat};

    use super::*;
    use crate::testing::TempDir;

    /// A folder to delete things from.
    struct Home {
        temp: TempDir,
    }

    impl Home {
        fn new(name: &str) -> Self {
            Self {
                temp: TempDir::new(name),
            }
        }

        fn path(&self, below: &str) -> PathBuf {
            self.temp.path().join(below)
        }

        fn folder(&self, below: &str) {
            fs::create_dir_all(self.path(below)).unwrap();
        }

        fn file(&self, below: &str) {
            let path = self.path(below);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, below).unwrap();
        }

        fn handle(&self, below: &str) -> OwnedFd {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            openat(CWD, self.path(below), flags, Mode::empty()).unwrap()
        }

        fn place(&self) -> Place {
            let metadata = fs::metadata(self.temp.path()).unwrap();
            Place {
                device: metadata.dev(),
                owner: metadata.uid(),
            }
        }

        fn delete(&self, name: &str) -> Deleted {
            let parent = self.handle("");
            delete_entry(parent.as_fd(), OsStr::new(name), self.place(), &mut || {})
        }

        /// Calls `swap` once, when the walk has looked at `at` and not yet touched it.
        fn delete_while(&self, name: &str, at: &str, swap: impl FnOnce()) -> Deleted {
            let parent = self.handle("");
            let mut swap = Some(swap);
            let deleted = delete_watched(
                parent.as_fd(),
                OsStr::new(name),
                self.place(),
                &mut || {},
                &mut |path| {
                    if path == Path::new(at)
                        && let Some(swap) = swap.take()
                    {
                        swap();
                    }
                },
            );
            assert!(swap.is_none(), "{at} was never looked at");
            deleted
        }

        fn gone(&self, below: &str) -> bool {
            fs::symlink_metadata(self.path(below)).is_err()
        }
    }

    fn left(deleted: &Deleted) -> Vec<(&str, Why)> {
        let mut left: Vec<(&str, Why)> = deleted
            .left
            .iter()
            .map(|left| (left.path.to_str().unwrap(), left.why))
            .collect();
        left.sort_by_key(|(path, _)| *path);
        left
    }

    /// Names, modes and contents of everything under `folder`.
    fn snapshot(folder: &Path) -> Vec<(PathBuf, u32, Vec<u8>)> {
        let mut found = Vec::new();
        let mut pending = vec![folder.to_path_buf()];
        while let Some(next) = pending.pop() {
            for entry in fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                let content = if metadata.is_file() {
                    fs::read(&path).unwrap()
                } else {
                    Vec::new()
                };
                if metadata.is_dir() {
                    pending.push(path.clone());
                }
                found.push((path, metadata.mode(), content));
            }
        }
        found.sort();
        found
    }

    #[test]
    fn a_folder_goes_with_everything_in_it() {
        let home = Home::new("delete-all");
        home.file("app/a");
        home.file("app/sub/deeper/b");
        home.folder("app/empty");
        let _socket = UnixListener::bind(home.path("app/sock")).unwrap();
        let fifo = home.path("app/pipe");
        mknodat(CWD, &fifo, FileType::Fifo, Mode::RUSR, 0).unwrap();
        home.file("other/keep");

        let bytes: u64 = ["app/a", "app/sub/deeper/b"]
            .iter()
            .map(|file| fs::metadata(home.path(file)).unwrap().blocks() * 512)
            .sum();
        let deleted = home.delete("app");

        assert!(home.gone("app"));
        assert!(!home.gone("other/keep"));
        assert_eq!(left(&deleted), []);
        assert_eq!((deleted.files, deleted.folders, deleted.links), (4, 4, 0));
        assert!(deleted.bytes >= bytes);
        assert!(deleted.whole());
    }

    #[test]
    fn a_single_file_and_a_single_link_go_alone() {
        let home = Home::new("delete-one");
        home.file("file");
        home.file("target/keep");
        symlink(home.path("target"), home.path("link")).unwrap();
        assert_eq!(home.delete("file").files, 1);
        assert_eq!(home.delete("link").links, 1);
        assert!(home.gone("file") && home.gone("link"));
        assert!(!home.gone("target/keep"));
    }

    #[test]
    fn an_entry_that_is_not_there_is_no_error() {
        let home = Home::new("delete-none");
        assert_eq!(home.delete("none"), Deleted::default());
    }

    #[test]
    fn a_tick_comes_for_every_removed_file_and_link() {
        let home = Home::new("delete-tick");
        home.file("app/a");
        home.file("app/b");
        symlink("a", home.path("app/c")).unwrap();
        let mut ticks = 0;
        let parent = home.handle("");
        delete_entry(parent.as_fd(), OsStr::new("app"), home.place(), &mut || {
            ticks += 1;
        });
        assert_eq!(ticks, 3);
    }

    /// Each bad name is refused before the kernel sees it. The handle is of `outer/inner`, so `..` would reach
    /// `outer`, and `sub/file` would reach through `sub`.
    fn refused(name: OsString) {
        let home = Home::new("delete-name");
        home.file("outer/keep");
        home.file("outer/inner/sub/file");
        let parent = home.handle("outer/inner");
        let before = snapshot(&home.path("outer"));
        let deleted = delete_entry(parent.as_fd(), &name, home.place(), &mut || {});
        assert_eq!(snapshot(&home.path("outer")), before);
        assert_eq!(deleted.left.len(), 1, "{name:?}");
        assert_eq!(deleted.left[0].why, Why::BadName, "{name:?}");
        assert_eq!(deleted.left_total, 1);
    }

    #[test]
    fn an_empty_name_is_refused() {
        refused(OsString::new());
    }

    #[test]
    fn a_dot_is_refused() {
        refused(".".into());
    }

    #[test]
    fn two_dots_are_refused() {
        refused("..".into());
    }

    #[test]
    fn a_name_with_a_slash_is_refused() {
        refused("sub/file".into());
    }

    #[test]
    fn a_name_with_a_nul_is_refused() {
        refused(OsString::from_vec(b"sub\0file".to_vec()));
    }

    #[test]
    fn links_that_point_out_are_removed_and_the_target_is_unchanged() {
        let home = Home::new("delete-precious");
        home.file("precious/photo");
        home.file("precious/deep/letter");
        home.folder("app/one/two/three");
        for link in [
            "app/l1",
            "app/one/l2",
            "app/one/two/l3",
            "app/one/two/three/l4",
        ] {
            symlink(home.path("precious"), home.path(link)).unwrap();
        }
        symlink("../../precious/photo", home.path("app/one/relative")).unwrap();
        home.folder("app/one/two/swapped");
        let before = snapshot(&home.path("precious"));

        // A folder swapped for a link to the precious one while the walk is at it.
        let deleted = home.delete_while("app", "app/one/two/swapped", || {
            fs::rename(home.path("app/one/two/swapped"), home.path("aside")).unwrap();
            symlink(home.path("precious"), home.path("app/one/two/swapped")).unwrap();
        });

        assert_eq!(snapshot(&home.path("precious")), before);
        assert_eq!(left(&deleted), [("app/one/two/swapped", Why::Changed)]);
        assert_eq!(deleted.links, 5);
    }

    #[test]
    fn a_folder_swapped_for_another_folder_is_left() {
        let home = Home::new("delete-swap-folder");
        home.file("app/sub/old");
        home.file("theirs/new");
        let deleted = home.delete_while("app", "app/sub", || {
            fs::rename(home.path("app/sub"), home.path("aside")).unwrap();
            fs::rename(home.path("theirs"), home.path("app/sub")).unwrap();
        });
        assert!(!home.gone("app/sub/new"));
        assert!(!home.gone("aside/old"));
        assert_eq!(left(&deleted), [("app/sub", Why::Changed)]);
    }

    #[test]
    fn a_file_swapped_for_a_folder_is_left() {
        let home = Home::new("delete-swap-file");
        home.file("app/entry");
        let deleted = home.delete_while("app", "app/entry", || {
            fs::rename(home.path("app/entry"), home.path("aside")).unwrap();
            home.file("app/entry/new");
        });
        assert!(!home.gone("app/entry/new"));
        assert_eq!(left(&deleted), [("app/entry", Why::Changed)]);
    }

    #[test]
    fn what_vanishes_during_the_walk_is_no_error() {
        let home = Home::new("delete-vanish");
        home.file("app/folder/a");
        home.file("app/file");
        let deleted = home.delete_while("app", "app/folder", || {
            fs::rename(home.path("app/folder"), home.path("aside")).unwrap();
        });
        assert_eq!(left(&deleted), []);
        assert!(home.gone("app"));
    }

    #[test]
    fn another_owner_is_left() {
        let home = Home::new("delete-owner");
        home.file("app/a");
        let parent = home.handle("");
        let place = Place {
            owner: home.place().owner + 1,
            ..home.place()
        };
        let deleted = delete_entry(parent.as_fd(), OsStr::new("app"), place, &mut || {});
        assert!(!home.gone("app/a"));
        assert_eq!(left(&deleted), [("app", Why::OtherOwner)]);
        assert_eq!(deleted.not_yours, 1);
    }

    #[test]
    fn another_file_system_is_left() {
        let home = Home::new("delete-device");
        home.file("app/a");
        let parent = home.handle("");
        let place = Place {
            device: home.place().device + 1,
            ..home.place()
        };
        let deleted = delete_entry(parent.as_fd(), OsStr::new("app"), place, &mut || {});
        assert!(!home.gone("app/a"));
        assert_eq!(left(&deleted), [("app", Why::OtherDevice)]);
    }

    #[test]
    fn a_folder_that_others_can_write_to_is_not_entered() {
        let home = Home::new("delete-open");
        home.file("app/group/a");
        home.file("app/world/b");
        home.file("app/mine");
        for (folder, mode) in [("app/group", 0o775), ("app/world", 0o757)] {
            fs::set_permissions(home.path(folder), fs::Permissions::from_mode(mode)).unwrap();
        }
        let deleted = home.delete("app");
        assert_eq!(
            left(&deleted),
            [
                ("app/group", Why::OthersCanWrite),
                ("app/world", Why::OthersCanWrite)
            ]
        );
        assert!(!home.gone("app/group/a") && !home.gone("app/world/b"));
        assert!(home.gone("app/mine"));
    }

    #[test]
    fn a_hard_link_is_removed_and_its_space_is_not_counted() {
        let home = Home::new("delete-hard");
        home.file("keep");
        home.folder("app");
        fs::hard_link(home.path("keep"), home.path("app/second")).unwrap();
        let folder = fs::metadata(home.path("app")).unwrap().blocks() * 512;
        let deleted = home.delete("app");
        assert!(!home.gone("keep"));
        assert_eq!((deleted.files, deleted.hard_linked), (1, 1));
        assert_eq!(deleted.bytes, folder);
    }

    #[test]
    fn past_the_deepest_level_everything_stays() {
        let home = Home::new("delete-deep");
        // `app` is level 0; a folder `d` at each level below it, a file in each.
        let mut path = String::from("app");
        for _ in 0..300 {
            path.push_str("/d");
        }
        home.folder(&path);
        let at = |level: usize| format!("app{}", "/d".repeat(level));
        for level in 0..=300 {
            fs::write(home.path(&at(level)).join("f"), "x").unwrap();
        }
        let deleted = home.delete("app");
        for level in 0..MAX_DEPTH {
            assert!(home.gone(&format!("{}/f", at(level))), "{level}");
        }
        assert!(!home.gone(&format!("{}/f", at(MAX_DEPTH))));
        assert!(!home.gone(&format!("{}/f", at(300))));
        assert_eq!(left(&deleted), [(at(MAX_DEPTH).as_str(), Why::TooDeep)]);
    }

    #[test]
    fn many_left_behind_are_counted_and_the_first_are_named() {
        let home = Home::new("delete-many");
        for i in 0..MAX_LEFT_LISTED + 5 {
            home.folder(&format!("app/d{i}"));
            let folder = home.path(&format!("app/d{i}"));
            fs::set_permissions(folder, fs::Permissions::from_mode(0o777)).unwrap();
        }
        let deleted = home.delete("app");
        assert_eq!(deleted.left.len(), MAX_LEFT_LISTED);
        assert_eq!(deleted.left_total, MAX_LEFT_LISTED as u64 + 5);
    }

    /// The test binary, run again in a mount namespace of its own, where a bind mount can be made.
    #[test]
    #[ignore = "needs unprivileged user namespaces; run with: cargo test -p tidewise-core a_bind_mount -- --ignored"]
    #[expect(
        clippy::disallowed_methods,
        reason = "a test starts unshare and mount inside its own namespace to make a bind mount"
    )]
    fn a_bind_mount_of_the_same_file_system_is_not_entered() {
        const INSIDE: &str = "TIDEWISE_BIND_TEST";
        let name = "delete::tests::a_bind_mount_of_the_same_file_system_is_not_entered";
        if std::env::var_os(INSIDE).is_none() {
            let status = std::process::Command::new("/usr/bin/unshare")
                .args(["--user", "--map-root-user", "--mount"])
                .arg(std::env::current_exe().unwrap())
                .args([name, "--exact", "--ignored", "--nocapture"])
                .env(INSIDE, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let home = Home::new("delete-bind");
        home.file("precious/photo");
        home.folder("app/mounted");
        home.file("app/a");
        let mounted = std::process::Command::new("/usr/bin/mount")
            .arg("--bind")
            .arg(home.path("precious"))
            .arg(home.path("app/mounted"))
            .status()
            .unwrap();
        assert!(mounted.success());
        let deleted = home.delete("app");
        assert!(!home.gone("precious/photo"));
        assert_eq!(left(&deleted), [("app/mounted", Why::OtherDevice)]);
        assert!(home.gone("app/a"));
    }
}
