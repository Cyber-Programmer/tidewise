//! Deletes one entry of a folder, as the person, by walking open folder handles (decision 0022, threat T-30).
//!
//! Nothing is reached by path: every look, open and removal names one entry relative to a folder that is already open.
//! A link is removed itself, never followed. Another file system or mount is never entered. What belongs to someone
//! else stays, and so does everything inside a folder that group or others may write to. Anything that does not look
//! as it did a moment ago is left and reported.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat, unlinkat,
};
use rustix::io::Errno;

use crate::walk::Place;

/// How many levels of folders are entered below the one being deleted. Each level holds one open handle.
pub const MAX_DEPTH: usize = 256;

/// How many of the entries left behind are named. All of them are counted.
pub const MAX_LEFT_LISTED: usize = 100;

/// Write permission for the group and for others.
pub(crate) const OTHERS_CAN_WRITE: u32 = 0o022;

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
    /// Not something the screen offers: not a scanned folder, or one that holds keys or sign-ins.
    NotOffered,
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
    /// One entry left alone, and nothing done.
    pub(crate) fn refused(path: PathBuf, why: Why) -> Self {
        let not_yours = u64::from(why == Why::OtherOwner);
        Self {
            left: vec![Left { path, why }],
            left_total: 1,
            not_yours,
            ..Self::default()
        }
    }

    pub(crate) fn add_left(&mut self, path: PathBuf, why: Why) {
        self.left_total += 1;
        if why == Why::OtherOwner {
            self.not_yours += 1;
        }
        if self.left.len() < MAX_LEFT_LISTED {
            self.left.push(Left { path, why });
        }
    }

    /// Whether nothing was left behind.
    pub fn whole(&self) -> bool {
        self.left_total == 0
    }
}

/// Opens a folder to delete things in, and looks at what it is: the person's own, nobody else may write to it, and no
/// part of the path is a link. `holder` is the folder `path` starts at (`CWD` for an absolute path).
pub(crate) fn open_own_folder(
    holder: BorrowedFd<'_>,
    path: &Path,
    uid: u32,
) -> Result<(OwnedFd, Stat), Why> {
    let handle = openat2(
        holder,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|error| match error {
        Errno::NOTDIR | Errno::LOOP => Why::Changed,
        other => failed(other),
    })?;
    let stat = fstat(&handle).map_err(failed)?;
    if stat.st_uid != uid {
        return Err(Why::OtherOwner);
    }
    if stat.st_mode & OTHERS_CAN_WRITE != 0 {
        return Err(Why::OthersCanWrite);
    }
    Ok((handle, stat))
}

/// What a scan saw of an entry, so that deleting can tell it is still that entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub device: u64,
    pub inode: u64,
    /// The status-change time, where a change to the entry itself must show; `None` where it changes in use.
    pub changed: Option<(i64, i64)>,
}

impl Stamp {
    /// The stamp of `name` in `holder`, not following a link.
    pub(crate) fn of(holder: BorrowedFd<'_>, name: &Path) -> Result<Self, Errno> {
        let stat = statat(holder, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(Self::from_stat(&stat))
    }

    fn from_stat(stat: &Stat) -> Self {
        Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            changed: Some((
                stat.st_ctime,
                i64::try_from(stat.st_ctime_nsec).unwrap_or_default(),
            )),
        }
    }

    pub(crate) fn matches(&self, stat: &Stat) -> bool {
        let now = Self::from_stat(stat);
        (self.device, self.inode) == (now.device, now.inode)
            && self.changed.is_none_or(|then| now.changed == Some(then))
    }
}

/// Deletes the entry `name` of the open folder `parent`, with everything under it, within `place`. Without `expected`,
/// an entry that is not there is not an error; with it, the entry is deleted only if it is still the one that was
/// seen. `tick` is called after each removed file or link.
pub fn delete_entry(
    parent: BorrowedFd<'_>,
    name: &OsStr,
    place: Place,
    expected: Option<Stamp>,
    tick: &mut dyn FnMut(),
) -> Deleted {
    delete_watched(parent, name, place, expected, tick, &mut |_| {})
}

/// Whether `name` names one entry of a folder and nothing else.
pub(crate) fn is_plain_name(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes != b"."
        && bytes != b".."
        && !bytes.iter().any(|&byte| byte == b'/' || byte == 0)
}

/// The app's one removal. `unlinkat` relative to an open folder never follows a link, and removes a folder only when
/// asked to and only an empty one.
#[expect(
    clippy::disallowed_methods,
    reason = "the app's one unlinkat, as the person: one entry of an open folder, decision 0022"
)]
pub(crate) fn unlink_entry(
    holder: BorrowedFd<'_>,
    name: &OsStr,
    flags: AtFlags,
) -> Result<(), Errno> {
    if !is_plain_name(name) {
        return Err(Errno::INVAL);
    }
    unlinkat(holder, name, flags)
}

/// A folder that has been entered and is being emptied.
struct Open {
    handle: OwnedFd,
    /// Its name in the folder that holds it.
    name: OsString,
    path: PathBuf,
    /// What is still to do in it.
    names: Vec<OsString>,
    disk_bytes: u64,
    /// `left_total` when it was entered.
    left_before: u64,
    /// Its device and inode.
    id: (u64, u64),
}

impl Open {
    /// Whether it is still under its name in `holder`, the folder it was entered from.
    fn in_place(&self, holder: BorrowedFd<'_>) -> bool {
        statat(holder, &self.name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|now| (now.st_dev, now.st_ino) == self.id)
    }
}

/// The first entered folder that was moved or replaced, from the item down.
fn moved<'a>(parent: BorrowedFd<'_>, entered: &'a [Open]) -> Option<&'a Open> {
    let mut holder = parent;
    for folder in entered {
        if !folder.in_place(holder) {
            return Some(folder);
        }
        holder = folder.handle.as_fd();
    }
    None
}

struct Walk<'a> {
    place: Place,
    expected: Option<Stamp>,
    done: Deleted,
    tick: &'a mut dyn FnMut(),
    looked: &'a mut dyn FnMut(&Path),
}

/// `delete_entry`, with a call between the look at an entry and what is done with it, so that a test can change the
/// entry in that moment.
fn delete_watched(
    parent: BorrowedFd<'_>,
    name: &OsStr,
    place: Place,
    expected: Option<Stamp>,
    tick: &mut dyn FnMut(),
    looked: &mut dyn FnMut(&Path),
) -> Deleted {
    let mut walk = Walk {
        place,
        expected,
        done: Deleted::default(),
        tick,
        looked,
    };
    // A list of open folders of its own, so no depth of tree can overflow the call stack.
    let mut entered = Vec::new();
    entered.extend(walk.visit(parent, name, PathBuf::from(name), 0));
    loop {
        let level = entered.len();
        let Some(folder) = entered.last_mut() else {
            break;
        };
        if let Some(name) = folder.names.pop() {
            let path = folder.path.join(&name);
            let child = walk.visit(folder.handle.as_fd(), &name, path, level);
            let Some(child) = child else {
                continue;
            };
            // Asked once per folder entered, not per file: what was restored or renamed away while we worked is no
            // longer what was reviewed, so the whole item stops here.
            if let Some(folder) = moved(parent, &entered) {
                walk.leave(folder.path.clone(), Why::Changed);
                break;
            }
            entered.push(child);
        } else if let Some(emptied) = entered.pop() {
            let holder = entered
                .last()
                .map_or(parent, |holder: &Open| holder.handle.as_fd());
            walk.remove_folder(holder, emptied);
        }
    }
    walk.done
}

impl Walk<'_> {
    fn leave(&mut self, path: PathBuf, why: Why) {
        self.done.add_left(path, why);
    }

    /// Looks at one entry. A folder that may be entered is returned open; anything else is removed or left here.
    fn visit(
        &mut self,
        holder: BorrowedFd<'_>,
        name: &OsStr,
        path: PathBuf,
        level: usize,
    ) -> Option<Open> {
        if !is_plain_name(name) {
            self.leave(path, Why::BadName);
            return None;
        }
        // Only the entry that was asked for has a stamp to answer to.
        let expected = self.expected.filter(|_| level == 0);
        let stat = match statat(holder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => {
                if expected.is_some() {
                    self.leave(path, Why::Changed);
                }
                return None;
            }
            Err(error) => {
                self.leave(path, failed(error));
                return None;
            }
        };
        if expected.is_some_and(|expected| !expected.matches(&stat)) {
            self.leave(path, Why::Changed);
            return None;
        }
        if stat.st_dev != self.place.device {
            self.leave(path, Why::OtherDevice);
            return None;
        }
        if stat.st_uid != self.place.owner {
            self.leave(path, Why::OtherOwner);
            return None;
        }
        (self.looked)(&path);
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            self.enter(holder, name, path, level, &stat)
        } else {
            self.remove_entry(holder, name, path, &stat);
            None
        }
    }

    fn remove_entry(&mut self, holder: BorrowedFd<'_>, name: &OsStr, path: PathBuf, stat: &Stat) {
        match unlink_entry(holder, name, AtFlags::empty()) {
            Ok(()) => {}
            Err(Errno::NOENT) => return,
            // A folder took its place.
            Err(Errno::ISDIR) => return self.leave(path, Why::Changed),
            Err(Errno::BUSY) => return self.leave(path, Why::OtherDevice),
            Err(error) => return self.leave(path, failed(error)),
        }
        if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
            self.done.links += 1;
        } else {
            self.done.files += 1;
        }
        if stat.st_nlink > 1 {
            self.done.hard_linked += 1;
        } else {
            self.done.bytes = self.done.bytes.saturating_add(disk_bytes(stat));
        }
        (self.tick)();
    }

    fn enter(
        &mut self,
        holder: BorrowedFd<'_>,
        name: &OsStr,
        path: PathBuf,
        level: usize,
        seen: &Stat,
    ) -> Option<Open> {
        if seen.st_mode & OTHERS_CAN_WRITE != 0 {
            self.leave(path, Why::OthersCanWrite);
            return None;
        }
        if level >= MAX_DEPTH {
            self.leave(path, Why::TooDeep);
            return None;
        }
        // `NO_XDEV` refuses a mount point, a bind mount of the same file system too, which the device number cannot
        // tell apart.
        let opened = openat2(
            holder,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        );
        let handle = match opened {
            Ok(handle) => handle,
            Err(Errno::NOENT) => return None,
            Err(error) => {
                let why = match error {
                    Errno::NOTDIR | Errno::LOOP => Why::Changed,
                    Errno::XDEV => Why::OtherDevice,
                    other => failed(other),
                };
                self.leave(path, why);
                return None;
            }
        };
        match fstat(&handle) {
            Ok(now) if (now.st_dev, now.st_ino) == (seen.st_dev, seen.st_ino) => {}
            Ok(_) => {
                self.leave(path, Why::Changed);
                return None;
            }
            Err(error) => {
                self.leave(path, failed(error));
                return None;
            }
        }
        let left_before = self.done.left_total;
        let names = match names_in(&handle) {
            Ok(names) => names,
            Err(error) => {
                self.leave(path, failed(error));
                return None;
            }
        };
        Some(Open {
            handle,
            name: name.to_os_string(),
            path,
            names,
            disk_bytes: disk_bytes(seen),
            left_before,
            id: (seen.st_dev, seen.st_ino),
        })
    }

    fn remove_folder(&mut self, holder: BorrowedFd<'_>, folder: Open) {
        if !folder.in_place(holder) {
            return self.leave(folder.path, Why::Changed);
        }
        match unlink_entry(holder, &folder.name, AtFlags::REMOVEDIR) {
            Ok(()) => {
                self.done.folders += 1;
                self.done.bytes = self.done.bytes.saturating_add(folder.disk_bytes);
            }
            Err(Errno::NOENT) => {}
            // What was left inside is named already; anything else in it appeared while we worked.
            Err(Errno::NOTEMPTY) => {
                if self.done.left_total == folder.left_before {
                    self.leave(folder.path, Why::Changed);
                }
            }
            Err(Errno::NOTDIR) => self.leave(folder.path, Why::Changed),
            Err(Errno::BUSY) => self.leave(folder.path, Why::OtherDevice),
            Err(error) => self.leave(folder.path, failed(error)),
        }
    }
}

fn names_in(folder: &OwnedFd) -> Result<Vec<OsString>, Errno> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(OsStr::from_bytes(name).to_os_string());
        }
    }
    Ok(names)
}

pub(crate) fn failed(error: Errno) -> Why {
    Why::Failed(io::Error::from(error).kind())
}

/// The space an entry takes: `st_blocks` counts units of 512 bytes.
fn disk_bytes(stat: &Stat) -> u64 {
    u64::try_from(stat.st_blocks)
        .unwrap_or(0)
        .saturating_mul(512)
}

#[cfg(test)]
mod tests {
    use std::fs;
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
            delete_entry(
                parent.as_fd(),
                OsStr::new(name),
                self.place(),
                None,
                &mut || {},
            )
        }

        fn delete_seen(&self, name: &str, seen: Stamp) -> Deleted {
            let parent = self.handle("");
            let name = OsStr::new(name);
            delete_entry(parent.as_fd(), name, self.place(), Some(seen), &mut || {})
        }

        /// Calls `swap` once, when the walk has looked at `at` and not yet touched it.
        fn delete_while(&self, name: &str, at: &str, swap: impl FnOnce()) -> Deleted {
            let parent = self.handle("");
            let mut swap = Some(swap);
            let deleted = delete_watched(
                parent.as_fd(),
                OsStr::new(name),
                self.place(),
                None,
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

    #[expect(
        clippy::disallowed_methods,
        reason = "the tests swap entries of their own temporary folders during a walk"
    )]
    fn move_to(from: PathBuf, to: PathBuf) {
        fs::rename(from, to).unwrap();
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
        delete_entry(
            parent.as_fd(),
            OsStr::new("app"),
            home.place(),
            None,
            &mut || {
                ticks += 1;
            },
        );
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
        let deleted = delete_entry(parent.as_fd(), &name, home.place(), None, &mut || {});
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
            move_to(home.path("app/one/two/swapped"), home.path("aside"));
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
            move_to(home.path("app/sub"), home.path("aside"));
            move_to(home.path("theirs"), home.path("app/sub"));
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
            move_to(home.path("app/entry"), home.path("aside"));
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
            move_to(home.path("app/folder"), home.path("aside"));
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
        let deleted = delete_entry(parent.as_fd(), OsStr::new("app"), place, None, &mut || {});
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
        let deleted = delete_entry(parent.as_fd(), OsStr::new("app"), place, None, &mut || {});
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

    #[test]
    fn a_seen_entry_that_is_gone_is_reported_as_changed() {
        let home = Home::new("seen-gone");
        home.file("app");
        let seen = Stamp::of(home.handle("").as_fd(), Path::new("app")).unwrap();
        assert!(home.delete_seen("app", seen).whole());
        let again = home.delete_seen("app", seen);
        assert_eq!(again.left[0].why, Why::Changed);
    }

    /// Deletes `app`, moving `from` to `to` once, when the walk is at the first file below it.
    fn delete_while_moving(home: &Home, from: &str, to: &str) -> Deleted {
        let (from, to) = (home.path(from), home.path(to));
        let parent = home.handle("");
        let mut moved = false;
        delete_watched(
            parent.as_fd(),
            OsStr::new("app"),
            home.place(),
            None,
            &mut || {},
            &mut |path| {
                if !moved && path.ends_with("file") {
                    moved = true;
                    move_to(from.clone(), to.clone());
                }
            },
        )
    }

    #[test]
    fn a_folder_moved_away_mid_walk_is_left_and_reported() {
        let home = Home::new("moved");
        for name in ["a", "b", "c"] {
            home.file(&format!("app/{name}/file"));
        }
        let deleted = delete_while_moving(&home, "app", "restored");
        // Only the folder the walk was already in is emptied.
        assert_eq!(deleted.files, 1);
        assert_eq!(deleted.left.len(), 1, "{deleted:?}");
        assert_eq!(deleted.left[0].why, Why::Changed);
        let kept = ["a", "b", "c"]
            .iter()
            .filter(|name| home.path(&format!("restored/{name}/file")).exists())
            .count();
        assert_eq!(kept, 2);
    }

    #[test]
    fn a_folder_inside_that_was_moved_away_stops_the_item() {
        let home = Home::new("moved-inside");
        for name in ["a", "b", "c"] {
            home.file(&format!("app/build/{name}/file"));
        }
        let deleted = delete_while_moving(&home, "app/build", "final");
        assert_eq!(deleted.files, 1);
        assert_eq!(deleted.left[0].why, Why::Changed);
    }

    /// With no folder below it, a moved folder is only noticed at its end: it is never reported as gone.
    #[test]
    fn a_flat_folder_moved_away_is_reported_as_changed() {
        let home = Home::new("moved-flat");
        home.file("app/one");
        home.file("app/two");
        let (from, to) = (home.path("app"), home.path("restored"));
        let deleted = home.delete_while("app", "app/one", || move_to(from, to));
        assert!(!deleted.whole(), "{deleted:?}");
        assert_eq!(deleted.left[0].why, Why::Changed);
    }
}
