//! What is in the Trash (WBS 8.7, decision 0022): the home Trash and the ones on other local disks. Read-only, links
//! are never followed, `directorysizes` is never read.
//!
//! Each disk is looked at on a thread of its own with a time limit. A thread that is out of time is left behind, never
//! joined: a mount that does not answer can keep one stuck until it does.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, CWD, FileType, statat};
use rustix::io::Errno;

use crate::delete::{self, Stamp};
use crate::mountinfo::{Mount, MountKind, mount_kind};
use crate::trashinfo::{Deleted, TrashInfo, TrashInfoError, parse_trashinfo};
use crate::walk::{Counted, Limits, Measured, Place, measure};

/// How long a disk has to answer the first look.
pub const LOOK_LIMIT: Duration = Duration::from_secs(2);

/// Why something was not looked into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    Network,
    Fuse,
    /// A file system Tidewise does not know, by its type.
    UnknownKind(String),
    TimedOut,
    BadTrash(BadTrash),
}

/// Why a folder that should be a Trash is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadTrash {
    /// A shared `.Trash` without the sticky bit.
    NotSticky,
    IsALink,
    NotAFolder,
    NotYours,
    /// Group or others may write to it, so nothing in it can be deleted.
    OthersCanWrite,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The mount point, or the folder that is wrong.
    pub path: PathBuf,
    pub reason: SkipReason,
}

/// What an item's `.trashinfo` gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemInfo {
    Read,
    /// No info file: origin unknown.
    Missing,
    /// There is one and it says nothing; `None` if it could not be read at all.
    Unreadable(Option<TrashInfoError>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    File,
    Folder,
    Link,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashItem {
    /// The Trash folder it is in.
    pub trash: PathBuf,
    /// Its name under `files/`.
    pub file_name: OsString,
    /// What it was when listed: only that is deleted. `None` if it could not be looked at.
    pub stamp: Option<Stamp>,
    /// Where it was, when known.
    pub original: Option<PathBuf>,
    pub deleted: Option<Deleted>,
    pub info: ItemInfo,
    pub kind: ItemKind,
    pub measured: Measured,
    /// A folder that group or others may write to: it is not entered, so it cannot be deleted.
    pub others_can_write: bool,
}

impl TrashItem {
    /// The name it had, or the one it has in the Trash.
    pub fn name(&self) -> &OsStr {
        self.original
            .as_deref()
            .and_then(|path| path.file_name())
            .unwrap_or(&self.file_name)
    }

    pub fn size(&self) -> Counted {
        match self.measured.partial {
            None => Counted::Whole(self.measured.disk_bytes),
            Some(_) => Counted::AtLeast(self.measured.disk_bytes),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trash {
    pub items: Vec<TrashItem>,
    /// `.trashinfo` files whose item is gone.
    pub info_without_item: Vec<PathBuf>,
    pub skipped: Vec<Skipped>,
    /// A Trash holds more entries than are listed.
    pub partial: bool,
    /// The Trash folders that were listed, so that emptying can tell each is still the one that was read.
    pub folders: Vec<TrashFolder>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashFolder {
    pub path: PathBuf,
    /// Its device and inode.
    pub id: (u64, u64),
    /// `files/` and `info/` when listed, `None` if not there. Anything added, taken out or renamed in them shows.
    pub files: Option<Stamp>,
    pub info: Option<Stamp>,
}

/// What to look at.
#[derive(Debug, Clone)]
pub struct Scan {
    pub home_trash: Option<PathBuf>,
    pub mounts: Vec<Mount>,
    pub uid: u32,
    pub limits: Limits,
    pub look_limit: Duration,
}

/// `$XDG_DATA_HOME/Trash` if that is absolute, else `$HOME/.local/share/Trash`.
pub fn home_trash(xdg_data_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let absolute = |value: &OsStr| Some(PathBuf::from(value)).filter(|path| path.is_absolute());
    xdg_data_home
        .and_then(absolute)
        .or_else(|| {
            home.and_then(absolute)
                .map(|home| home.join(".local/share"))
        })
        .map(|data| data.join("Trash"))
}

/// What happened to one listed item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemDeleted {
    pub trash: PathBuf,
    pub file_name: OsString,
    /// Nothing of it is left under `files/`; its `.trashinfo` is then removed too.
    pub gone: bool,
    pub deleted: delete::Deleted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Emptied {
    /// One for each listed item, in the list's order.
    pub items: Vec<ItemDeleted>,
    /// `.trashinfo` files that had no item, now removed.
    pub info_removed: Vec<PathBuf>,
}

/// Where emptying is: the item's place in the list, and the files removed so far in all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrashProgress {
    pub item: usize,
    pub files: u64,
}

/// Deletes the listed items for good: each item, then its `.trashinfo` only if nothing of the item is left. What was
/// put in the Trash after the scan stays. `directorysizes` is not touched.
pub fn empty_trash(trash: &Trash, uid: u32, progress: &mut dyn FnMut(TrashProgress)) -> Emptied {
    let mut emptied = Emptied::default();
    let mut files = 0;
    // Every listed Trash is opened and compared before anything goes: deleting changes `files/` and `info/` itself.
    let open: Vec<(&Path, Result<OpenTrash, delete::Why>)> = trash
        .folders
        .iter()
        .map(|folder| (folder.path.as_path(), open_trash(folder, uid)))
        .collect();
    let opened = |path: &Path| {
        open.iter()
            .find(|(listed, _)| *listed == path)
            .map(|(_, folder)| folder.as_ref())
    };
    for (item, listed) in trash.items.iter().enumerate() {
        let name = listed.file_name.as_os_str();
        let refused = |why| (false, delete::Deleted::refused(name.into(), why));
        let (gone, deleted) = match (opened(&listed.trash), listed.stamp) {
            _ if !delete::is_plain_name(name) => refused(delete::Why::BadName),
            (None, _) => refused(delete::Why::NotOffered),
            (Some(Err(why)), _) => refused(*why),
            (Some(Ok(_)), None) => refused(delete::Why::Changed),
            (Some(Ok(folder)), Some(seen)) => folder.remove(name, uid, seen, &mut || {
                files += 1;
                progress(TrashProgress { item, files });
            }),
        };
        emptied.items.push(ItemDeleted {
            trash: listed.trash.clone(),
            file_name: listed.file_name.clone(),
            gone,
            deleted,
        });
    }
    for info in &trash.info_without_item {
        let folder = info.parent().and_then(Path::parent).and_then(opened);
        if folder.is_some_and(|folder| folder.is_ok_and(|folder| remove_orphan(folder, info))) {
            emptied.info_removed.push(info.clone());
        }
    }
    emptied
}

/// A listed Trash folder, opened again to delete in.
struct OpenTrash {
    files: OwnedFd,
    device: u64,
    /// `None` if `info/` cannot be used: items go, info files stay.
    info: Option<OwnedFd>,
}

/// The listed folder, only if it, its `files/` and its `info/` are still what the scan saw. Neither of the two is
/// entered through a link.
fn open_trash(listed: &TrashFolder, uid: u32) -> Result<OpenTrash, delete::Why> {
    // A parent of the Trash may be a link; what it leads to must be the folder that was read.
    let real = fs::canonicalize(&listed.path).map_err(|_| delete::Why::Changed)?;
    let (handle, found) = delete::open_own_folder(CWD, &real, uid)?;
    if (found.st_dev, found.st_ino) != listed.id {
        return Err(delete::Why::Changed);
    }
    let (files, stat) = delete::open_own_folder(handle.as_fd(), Path::new("files"), uid)?;
    if !listed.files.is_some_and(|seen| seen.matches(&stat)) {
        return Err(delete::Why::Changed);
    }
    let info = delete::open_own_folder(handle.as_fd(), Path::new("info"), uid).ok();
    if let (Some(seen), Some((_, now))) = (listed.info, &info)
        && !seen.matches(now)
    {
        return Err(delete::Why::Changed);
    }
    // An `info/` that was not there at the scan is someone else's doing.
    if listed.info.is_none() && info.is_some() {
        return Err(delete::Why::Changed);
    }
    Ok(OpenTrash {
        files,
        device: stat.st_dev,
        info: info.map(|(info, _)| info),
    })
}

impl OpenTrash {
    /// The item first, then its info file, and only if nothing of the item is left.
    fn remove(
        &self,
        name: &OsStr,
        uid: u32,
        seen: Stamp,
        tick: &mut dyn FnMut(),
    ) -> (bool, delete::Deleted) {
        let place = Place {
            device: self.device,
            owner: uid,
        };
        let mut deleted = delete::delete_entry(self.files.as_fd(), name, place, Some(seen), tick);
        let gone = deleted.whole() && missing(self.files.as_fd(), name);
        if let (true, Some(info)) = (gone, &self.info) {
            let info_name = info_name(name);
            match delete::unlink_entry(info.as_fd(), &info_name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(error) => {
                    deleted.add_left(PathBuf::from(info_name), delete::failed(error));
                }
            }
        }
        (gone, deleted)
    }
}

/// Removes one info file that has no item, if it still has none and is a plain file.
fn remove_orphan(folder: &OpenTrash, path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let Some(item) = name.as_bytes().strip_suffix(INFO.as_bytes()) else {
        return false;
    };
    let item = OsStr::from_bytes(item);
    if !delete::is_plain_name(name) || !delete::is_plain_name(item) {
        return false;
    }
    let Some(info) = &folder.info else {
        return false;
    };
    let old_file = statat(info, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
        FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
            && written_before(stat.st_mtime, SystemTime::now() - ARRIVING)
    });
    missing(folder.files.as_fd(), item)
        && old_file
        && delete::unlink_entry(info.as_fd(), name, AtFlags::empty()).is_ok()
}

/// The specification writes the info file before the item is moved in, which for a large one from another disk takes
/// a while: one younger than this is not yet without an item.
const ARRIVING: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether `mtime`, in seconds since 1970, is before `limit`. A time that says nothing is not.
fn written_before(mtime: i64, limit: SystemTime) -> bool {
    u64::try_from(mtime).is_ok_and(|seconds| UNIX_EPOCH + Duration::from_secs(seconds) < limit)
}

fn missing(folder: BorrowedFd<'_>, name: &OsStr) -> bool {
    matches!(
        statat(folder, name, AtFlags::SYMLINK_NOFOLLOW),
        Err(Errno::NOENT)
    )
}

fn info_name(item: &OsStr) -> OsString {
    let mut name = item.to_os_string();
    name.push(INFO);
    name
}

/// Lists every item. `elapsed` is the time since the scan began.
pub fn scan_trash(scan: &Scan, elapsed: Arc<dyn Fn() -> Duration + Send + Sync>) -> Trash {
    let mut trash = Trash::default();
    // Trash folders already listed, by (device, inode): a disk can be mounted in two places.
    let mut listed = HashSet::new();
    let mut places: Vec<Root> = scan.home_trash.iter().cloned().map(Root::Home).collect();
    for mount in &scan.mounts {
        let reason = match mount_kind(mount) {
            MountKind::Local => {
                places.push(Root::Disk(mount.point.clone()));
                continue;
            }
            MountKind::Pseudo => continue,
            MountKind::Network => SkipReason::Network,
            MountKind::Fuse => SkipReason::Fuse,
            MountKind::Unknown => SkipReason::UnknownKind(mount.fstype.clone()),
        };
        trash.skipped.push(Skipped {
            path: mount.point.clone(),
            reason,
        });
    }

    for place in places {
        let at = place.path().to_path_buf();
        let (uid, limits, clock) = (scan.uid, scan.limits, Arc::clone(&elapsed));
        let rest = limits
            .time
            .saturating_sub(elapsed())
            .saturating_add(scan.look_limit);
        let looked = within(
            scan.look_limit,
            rest,
            move || place.look(uid),
            move |(folders, skipped)| {
                let read: Vec<_> = folders
                    .into_iter()
                    .map(|folder| (folder.id, read_trash(&folder, uid, &limits, &*clock)))
                    .collect();
                (read, skipped)
            },
        );
        let Some((read, skipped)) = looked else {
            trash.skipped.push(Skipped {
                path: at,
                reason: SkipReason::TimedOut,
            });
            continue;
        };
        trash.skipped.extend(skipped);
        for (id, mut one) in read {
            if listed.insert(id) {
                trash.folders.append(&mut one.folders);
                trash.items.append(&mut one.items);
                trash.info_without_item.append(&mut one.info_without_item);
                trash.skipped.append(&mut one.skipped);
                trash.partial |= one.partial;
            }
        }
    }
    trash
}

/// Where a Trash may be.
enum Root {
    Home(PathBuf),
    /// A local disk's top folder.
    Disk(PathBuf),
}

/// A Trash folder that passed its checks.
struct Folder {
    path: PathBuf,
    /// Where its relative paths start; the home Trash has none.
    top: Option<PathBuf>,
    id: (u64, u64),
}

impl Root {
    fn path(&self) -> &Path {
        match self {
            Self::Home(path) | Self::Disk(path) => path,
        }
    }

    /// The Trash folders here that may be used, and what is wrong with the others.
    fn look(&self, uid: u32) -> (Vec<Folder>, Vec<Skipped>) {
        let mut folders = Vec::new();
        let mut skipped = Vec::new();
        let mut add =
            |path: PathBuf, top: Option<&Path>, skipped: &mut Vec<Skipped>| match own_folder(
                &path, uid,
            ) {
                Ok(Some(id)) => folders.push(Folder {
                    path,
                    top: top.map(Path::to_path_buf),
                    id,
                }),
                Ok(None) => {}
                Err(why) => skipped.push(Skipped {
                    path,
                    reason: SkipReason::BadTrash(why),
                }),
            };
        match self {
            Self::Home(path) => add(path.clone(), None, &mut skipped),
            Self::Disk(top) => {
                // The specification: `.Trash` must be a real folder with the sticky bit, else it is not used.
                let shared = top.join(".Trash");
                match shared_folder(&shared) {
                    Ok(true) => add(shared.join(uid.to_string()), Some(top), &mut skipped),
                    Ok(false) => {}
                    Err(why) => skipped.push(Skipped {
                        path: shared,
                        reason: SkipReason::BadTrash(why),
                    }),
                }
                add(top.join(format!(".Trash-{uid}")), Some(top), &mut skipped);
            }
        }
        (folders, skipped)
    }
}

/// What is at `path`, not following a link; `None` if nothing is.
fn look_at(path: &Path) -> Result<Option<Metadata>, BadTrash> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => Err(BadTrash::IsALink),
        Ok(metadata) if !metadata.is_dir() => Err(BadTrash::NotAFolder),
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(BadTrash::Unreadable),
    }
}

fn shared_folder(path: &Path) -> Result<bool, BadTrash> {
    match look_at(path)? {
        Some(metadata) if metadata.mode() & 0o1000 == 0 => Err(BadTrash::NotSticky),
        found => Ok(found.is_some()),
    }
}

/// The (device, inode) of a Trash folder of the user's own.
fn own_folder(path: &Path, uid: u32) -> Result<Option<(u64, u64)>, BadTrash> {
    match look_at(path)? {
        Some(metadata) if metadata.uid() != uid => Err(BadTrash::NotYours),
        Some(metadata) if others_can_write(&metadata) => Err(BadTrash::OthersCanWrite),
        found => Ok(found.map(|metadata| (metadata.dev(), metadata.ino()))),
    }
}

/// The rule of deleting: a folder like this is never entered.
fn others_can_write(metadata: &Metadata) -> bool {
    metadata.mode() & delete::OTHERS_CAN_WRITE != 0
}

/// The names in a folder, at most `cap` of them, and whether there were more. A folder that is not there is empty.
fn names(folder: &Path, cap: u64) -> Result<(Vec<OsString>, bool), BadTrash> {
    if look_at(folder)?.is_none() {
        return Ok((Vec::new(), false));
    }
    let mut names = Vec::new();
    let mut more = false;
    for entry in fs::read_dir(folder).map_err(|_| BadTrash::Unreadable)? {
        let entry = entry.map_err(|_| BadTrash::Unreadable)?;
        if names.len() as u64 >= cap {
            more = true;
            break;
        }
        names.push(entry.file_name());
    }
    names.sort();
    Ok((names, more))
}

fn read_trash(folder: &Folder, uid: u32, limits: &Limits, elapsed: &dyn Fn() -> Duration) -> Trash {
    let mut trash = Trash::default();
    let files = folder.path.join("files");
    let info = folder.path.join("info");
    let mut list = |path: &Path| match names(path, limits.entries) {
        Ok((names, more)) => {
            trash.partial |= more;
            names
        }
        Err(why) => {
            trash.skipped.push(Skipped {
                path: path.to_path_buf(),
                reason: SkipReason::BadTrash(why),
            });
            Vec::new()
        }
    };
    // Deleting would refuse either of the two, so nothing here is offered.
    for part in [&files, &info] {
        if matches!(look_at(part), Ok(Some(metadata)) if others_can_write(&metadata)) {
            trash.skipped.push(Skipped {
                path: part.clone(),
                reason: SkipReason::BadTrash(BadTrash::OthersCanWrite),
            });
            return trash;
        }
    }
    // Looked at before they are listed, so that what comes in while listing shows later.
    let seen = |path: &Path| Stamp::of(CWD, path).ok();
    trash.folders.push(TrashFolder {
        path: folder.path.clone(),
        id: folder.id,
        files: seen(&files),
        info: seen(&info),
    });
    let items = list(&files);
    let infos = list(&info);
    // The items are measured on the file system `files/` is on: a mount inside it is left out.
    let Ok(Some(found)) = look_at(&files) else {
        trash.info_without_item = orphans(&info, &files, &infos);
        return trash;
    };
    let place = Place {
        device: found.dev(),
        owner: uid,
    };

    let info_is_usable = look_at(&info).map(|_| ());

    for file_name in items {
        let path = files.join(&file_name);
        let metadata = fs::symlink_metadata(&path);
        let shared = matches!(&metadata, Ok(found) if found.is_dir() && others_can_write(found));
        let kind = match metadata.map(|metadata| metadata.file_type()) {
            Ok(kind) if kind.is_file() => ItemKind::File,
            Ok(kind) if kind.is_dir() => ItemKind::Folder,
            Ok(kind) if kind.is_symlink() => ItemKind::Link,
            _ => ItemKind::Other,
        };
        let mut info_name = file_name.clone();
        info_name.push(INFO);
        // Never through a linked `info/`: its files could be anyone's.
        let text = match info_is_usable {
            Ok(()) => read_info(&info.join(info_name)),
            Err(_) => Err(io::ErrorKind::InvalidData.into()),
        };
        let (info_state, original, deleted) = match text {
            Ok(Some(Ok(read))) => {
                // A relative path starts at the disk's top folder; in the home Trash it means nothing.
                let original = if read.path.is_absolute() {
                    Some(read.path)
                } else {
                    folder.top.as_ref().map(|top| top.join(read.path))
                };
                (ItemInfo::Read, original, read.deleted)
            }
            Ok(Some(Err(why))) => (ItemInfo::Unreadable(Some(why)), None, None),
            Ok(None) => (ItemInfo::Missing, None, None),
            Err(_) => (ItemInfo::Unreadable(None), None, None),
        };
        trash.items.push(TrashItem {
            trash: folder.path.clone(),
            stamp: Stamp::of(CWD, &path).ok(),
            measured: measure(&path, place, limits, elapsed),
            others_can_write: shared,
            file_name,
            original,
            deleted,
            info: info_state,
            kind,
        });
    }
    trash.info_without_item = orphans(&info, &files, &infos);
    trash
}

const INFO: &str = ".trashinfo";
/// An info file is a few lines; more than this is not one.
const MAX_INFO_BYTES: u64 = 64 * 1024;

/// The info files whose item is not there.
fn orphans(info: &Path, files: &Path, names: &[OsString]) -> Vec<PathBuf> {
    names
        .iter()
        .filter(|name| {
            let Some(item) = name.as_bytes().strip_suffix(INFO.as_bytes()) else {
                return false;
            };
            fs::symlink_metadata(files.join(OsStr::from_bytes(item)))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        })
        .map(|name| info.join(name))
        .collect()
}

/// `Ok(None)` if there is no info file. A link or anything but a small regular file is not read.
fn read_info(path: &Path) -> io::Result<Option<Result<TrashInfo, TrashInfoError>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() > MAX_INFO_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = Vec::new();
    File::open(path)?
        .take(MAX_INFO_BYTES)
        .read_to_end(&mut text)?;
    Ok(Some(parse_trashinfo(&text)))
}

/// Runs `look` and then `then` on a thread of its own. `None` if either takes longer than its limit; the thread is
/// then left to itself.
fn within<A: 'static, B: Send + 'static>(
    look_limit: Duration,
    rest_limit: Duration,
    look: impl FnOnce() -> A + Send + 'static,
    then: impl FnOnce(A) -> B + Send + 'static,
) -> Option<B> {
    let (looked, look_done) = mpsc::channel();
    let (finished, result) = mpsc::channel();
    // The handle is dropped: the thread is never joined, so a stuck one holds nothing up, not even the app's exit.
    std::thread::Builder::new()
        .name("trash-look".to_string())
        .spawn(move || {
            let found = look();
            // Nobody listens any more once a limit has passed.
            let _ = looked.send(());
            let _ = finished.send(then(found));
        })
        .ok()?;
    look_done.recv_timeout(look_limit).ok()?;
    result.recv_timeout(rest_limit).ok()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::testing::TempDir;

    fn uid_of(folder: &Path) -> u32 {
        fs::symlink_metadata(folder).unwrap().uid()
    }

    fn mount(point: &Path, fstype: &str) -> Mount {
        Mount {
            point: point.to_path_buf(),
            fstype: fstype.to_string(),
            source: "/dev/test".into(),
        }
    }

    fn scan(home_trash: Option<PathBuf>, mounts: Vec<Mount>, uid: u32) -> Trash {
        scan_trash(
            &Scan {
                home_trash,
                mounts,
                uid,
                limits: Limits::default(),
                look_limit: LOOK_LIMIT,
            },
            Arc::new(|| Duration::ZERO),
        )
    }

    /// `trash/files/<name>` with `info/<name>.trashinfo` saying `path`.
    fn put(trash: &Path, name: &str, path: Option<&str>) {
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        fs::write(trash.join("files").join(name), b"content").unwrap();
        if let Some(path) = path {
            fs::write(
                trash.join("info").join(format!("{name}.trashinfo")),
                format!("[Trash Info]\nPath={path}\nDeletionDate=2026-11-20T10:00:00\n"),
            )
            .unwrap();
        }
    }

    fn names(trash: &Trash) -> Vec<String> {
        trash
            .items
            .iter()
            .map(|item| item.file_name.to_string_lossy().into_owned())
            .collect()
    }

    /// Read-only, on this machine's own Trash and disks: counts and file system types only.
    #[test]
    #[ignore = "reads the real Trash; run with: cargo test -p tidewise-core real_trash -- --ignored --nocapture"]
    fn real_trash_is_listed() {
        let mounts = crate::mountinfo::parse_mountinfo(&fs::read("/proc/self/mountinfo").unwrap());
        let started = std::time::Instant::now();
        let found = scan_trash(
            &Scan {
                home_trash: home_trash(
                    std::env::var_os("XDG_DATA_HOME").as_deref(),
                    std::env::var_os("HOME").as_deref(),
                ),
                uid: crate::processes::own_uid(Path::new("/proc")).unwrap(),
                mounts,
                limits: Limits::default(),
                look_limit: LOOK_LIMIT,
            },
            Arc::new(move || started.elapsed()),
        );
        let total = Counted::total(found.items.iter().map(TrashItem::size));
        println!(
            "{} items in {:?}, {total:?}",
            found.items.len(),
            started.elapsed()
        );
        println!(
            "without info {}, info without item {}, partial {}",
            found
                .items
                .iter()
                .filter(|item| item.info != ItemInfo::Read)
                .count(),
            found.info_without_item.len(),
            found.partial
        );
        for skip in &found.skipped {
            println!("skipped: {:?}", skip.reason);
        }
    }

    #[test]
    fn the_home_trash_is_under_the_data_folder() {
        let of = |xdg: Option<&str>, home: Option<&str>| {
            home_trash(xdg.map(OsStr::new), home.map(OsStr::new))
        };
        assert_eq!(of(Some("/d"), Some("/h")), Some("/d/Trash".into()));
        assert_eq!(
            of(Some("d"), Some("/h")),
            Some("/h/.local/share/Trash".into())
        );
        assert_eq!(of(None, Some("/h")), Some("/h/.local/share/Trash".into()));
        assert_eq!(of(None, None), None);
    }

    #[test]
    fn every_item_is_listed_with_its_origin_and_our_own_size() {
        let data = TempDir::new("data");
        let outside = TempDir::new("outside");
        fs::write(outside.path().join("big"), vec![0; 100_000]).unwrap();
        let trash = data.path().join("Trash");
        put(
            &trash,
            "notes.txt",
            Some("/home/u/Documents/notes%20old.txt"),
        );
        put(&trash, "nameless", None);
        fs::create_dir(trash.join("files/project")).unwrap();
        fs::write(trash.join("files/project/a"), b"12345").unwrap();
        symlink(outside.path(), trash.join("files/project/out")).unwrap();
        symlink(outside.path().join("big"), trash.join("files/shortcut")).unwrap();
        fs::write(
            trash.join("info/project.trashinfo"),
            "[Trash Info]\nPath=/home/u/project\n",
        )
        .unwrap();
        fs::write(trash.join("info/shortcut.trashinfo"), "rubbish").unwrap();
        fs::write(trash.join("info/gone.trashinfo"), "[Trash Info]\nPath=/x\n").unwrap();
        fs::write(trash.join("directorysizes"), "1 2 gone\n").unwrap();

        let found = scan(Some(trash.clone()), Vec::new(), uid_of(data.path()));
        assert_eq!(
            names(&found),
            ["nameless", "notes.txt", "project", "shortcut"]
        );
        assert_eq!(found.info_without_item, [trash.join("info/gone.trashinfo")]);
        assert_eq!((found.partial, found.skipped.len()), (false, 0));
        let [nameless, notes, project, shortcut] = &found.items[..] else {
            panic!("four items");
        };
        assert_eq!(
            (nameless.info, nameless.original.as_deref()),
            (ItemInfo::Missing, None)
        );
        assert_eq!(nameless.name(), "nameless");
        assert_eq!(notes.info, ItemInfo::Read);
        assert_eq!(notes.name(), "notes old.txt");
        assert_eq!(
            notes.original.as_deref(),
            Some(Path::new("/home/u/Documents/notes old.txt"))
        );
        assert_eq!(
            notes.deleted.map(|d| (d.year, d.month, d.day)),
            Some((2026, 11, 20))
        );
        assert_eq!((notes.kind, notes.measured.bytes), (ItemKind::File, 7));
        assert_eq!(project.kind, ItemKind::Folder);
        assert_eq!(
            (
                project.measured.files,
                project.measured.links,
                project.measured.bytes
            ),
            (1, 1, 5)
        );
        assert_eq!(shortcut.kind, ItemKind::Link);
        assert_eq!(
            shortcut.info,
            ItemInfo::Unreadable(Some(TrashInfoError::NoHeader))
        );
        assert_eq!((shortcut.measured.links, shortcut.measured.bytes), (1, 0));
        assert_eq!(notes.size(), Counted::Whole(notes.measured.disk_bytes));
    }

    #[test]
    fn a_disks_own_trashes_are_listed_and_relative_paths_start_at_the_disk() {
        let disk = TempDir::new("disk");
        let uid = uid_of(disk.path());
        put(
            &disk.path().join(format!(".Trash-{uid}")),
            "one",
            Some("docs/one"),
        );
        let shared = disk.path().join(".Trash");
        put(&shared.join(uid.to_string()), "two", Some("two"));
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();

        let found = scan(None, vec![mount(disk.path(), "ext4")], uid);
        assert_eq!(found.skipped, []);
        let mut originals: Vec<_> = found
            .items
            .iter()
            .map(|item| item.original.clone())
            .collect();
        originals.sort();
        assert_eq!(
            originals,
            [
                Some(disk.path().join("docs/one")),
                Some(disk.path().join("two"))
            ]
        );
        // The same disk seen twice lists its items once.
        let twice = vec![mount(disk.path(), "ext4"), mount(disk.path(), "ext4")];
        assert_eq!(scan(None, twice, uid).items.len(), 2);
    }

    #[test]
    fn a_shared_trash_must_be_sticky_and_no_link_and_one_must_be_mine() {
        let disk = TempDir::new("bad");
        let uid = uid_of(disk.path());
        let shared = disk.path().join(".Trash");
        put(&shared.join(uid.to_string()), "x", Some("x"));
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        let found = scan(None, vec![mount(disk.path(), "ext4")], uid);
        assert_eq!(found.items, []);
        assert_eq!(
            found.skipped,
            [Skipped {
                path: shared,
                reason: SkipReason::BadTrash(BadTrash::NotSticky)
            }]
        );

        let other = TempDir::new("linked");
        let elsewhere = TempDir::new("elsewhere");
        put(elsewhere.path(), "y", Some("y"));
        symlink(elsewhere.path(), other.path().join(".Trash")).unwrap();
        let own = other.path().join(format!(".Trash-{uid}"));
        symlink(elsewhere.path(), &own).unwrap();
        let found = scan(None, vec![mount(other.path(), "ext4")], uid);
        assert_eq!(found.items, []);
        assert_eq!(
            found.skipped,
            [other.path().join(".Trash"), own].map(|path| Skipped {
                path,
                reason: SkipReason::BadTrash(BadTrash::IsALink)
            })
        );

        // A private Trash that belongs to someone else.
        let theirs = TempDir::new("theirs");
        let named = theirs.path().join(format!(".Trash-{}", uid + 1));
        put(&named, "z", Some("z"));
        let found = scan(None, vec![mount(theirs.path(), "ext4")], uid + 1);
        assert_eq!(found.items, []);
        assert_eq!(
            found.skipped[0].reason,
            SkipReason::BadTrash(BadTrash::NotYours)
        );
    }

    #[test]
    fn network_fuse_and_unknown_mounts_are_named_and_not_looked_at() {
        let disk = TempDir::new("remote");
        let uid = uid_of(disk.path());
        put(
            &disk.path().join(format!(".Trash-{uid}")),
            "one",
            Some("one"),
        );
        for (fstype, reason) in [
            ("nfs4", Some(SkipReason::Network)),
            ("fuse.sshfs", Some(SkipReason::Fuse)),
            (
                "overlay",
                Some(SkipReason::UnknownKind("overlay".to_string())),
            ),
            ("proc", None),
        ] {
            let found = scan(None, vec![mount(disk.path(), fstype)], uid);
            assert_eq!(found.items, [], "{fstype}");
            assert_eq!(
                found.skipped.first().map(|skip| skip.reason.clone()),
                reason,
                "{fstype}"
            );
        }
    }

    #[test]
    fn a_linked_info_or_files_folder_is_not_read_through() {
        let data = TempDir::new("linked-parts");
        let elsewhere = TempDir::new("parts");
        put(elsewhere.path(), "one", Some("/secret/place"));
        let trash = data.path().join("Trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::write(trash.join("files/one"), b"x").unwrap();
        symlink(elsewhere.path().join("info"), trash.join("info")).unwrap();

        let found = scan(Some(trash.clone()), Vec::new(), uid_of(data.path()));
        let skipped = Skipped {
            path: trash.join("info"),
            reason: SkipReason::BadTrash(BadTrash::IsALink),
        };
        assert_eq!(found.skipped, [skipped]);
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].original, None);
        assert_eq!(found.items[0].info, ItemInfo::Unreadable(None));

        let other = TempDir::new("linked-files");
        let trash = other.path().join("Trash");
        fs::create_dir_all(trash.join("info")).unwrap();
        symlink(elsewhere.path().join("files"), trash.join("files")).unwrap();
        let found = scan(Some(trash.clone()), Vec::new(), uid_of(other.path()));
        assert_eq!(found.items, []);
        assert_eq!(found.skipped[0].path, trash.join("files"));
    }

    #[test]
    fn a_trash_with_more_entries_than_the_cap_says_it_is_partial() {
        let data = TempDir::new("big");
        let trash = data.path().join("Trash");
        for name in ["a", "b", "c"] {
            put(&trash, name, None);
        }
        let found = scan_trash(
            &Scan {
                home_trash: Some(trash),
                mounts: Vec::new(),
                uid: uid_of(data.path()),
                limits: Limits {
                    entries: 2,
                    ..Limits::default()
                },
                look_limit: LOOK_LIMIT,
            },
            Arc::new(|| Duration::ZERO),
        );
        assert_eq!((found.items.len(), found.partial), (2, true));
    }

    #[test]
    fn a_look_that_does_not_answer_is_given_up_on() {
        let second = Duration::from_secs(1);
        assert_eq!(within(second, second, || 2, |a| a * 3), Some(6));
        // The sender stays here, so the look never answers.
        let (never, waiting) = mpsc::channel::<()>();
        let short = Duration::from_millis(50);
        let stuck = within(short, second, move || waiting.recv().is_ok(), |a| a);
        assert_eq!(stuck, None);
        drop(never);
        let (never, waiting) = mpsc::channel::<()>();
        let stuck = within(second, short, || (), move |()| waiting.recv().is_ok());
        assert_eq!(stuck, None);
        drop(never);
    }

    fn empty(found: &Trash, uid: u32) -> Emptied {
        empty_trash(found, uid, &mut |_| {})
    }

    fn gone(path: &Path) -> bool {
        fs::symlink_metadata(path).is_err()
    }

    /// A home Trash with these items, each with its info file.
    fn home_with(name: &str, items: &[&str]) -> (TempDir, PathBuf, u32) {
        let temp = TempDir::new(name);
        let trash = temp.path().join("Trash");
        for item in items {
            put(&trash, item, Some("/home/u/was-here"));
        }
        let uid = uid_of(temp.path());
        (temp, trash, uid)
    }

    #[test]
    fn every_item_goes_with_its_info_and_the_item_goes_first() {
        let (_temp, trash, uid) = home_with("empty-all", &["a", "b"]);
        fs::create_dir_all(trash.join("files/folder/sub")).unwrap();
        fs::write(trash.join("files/folder/sub/x"), "x").unwrap();
        fs::write(trash.join("directorysizes"), "4096 1 folder\n").unwrap();
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let mut info_there = Vec::new();
        let done = empty_trash(&found, uid, &mut |at| {
            let name = &found.items[at.item].file_name;
            let mut info = name.clone();
            info.push(".trashinfo");
            // The item without an info file is the folder.
            info_there.push(name == "folder" || !gone(&trash.join("info").join(info)));
        });
        assert_eq!(info_there, [true, true, true]);
        assert!(
            done.items
                .iter()
                .all(|item| item.gone && item.deleted.whole())
        );
        assert_eq!(done.items.len(), 3);
        assert_eq!(fs::read_dir(trash.join("files")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
        assert_eq!(
            fs::read_to_string(trash.join("directorysizes")).unwrap(),
            "4096 1 folder\n"
        );
    }

    #[test]
    fn an_item_that_is_not_fully_gone_keeps_its_info() {
        let (_temp, trash, uid) = home_with("empty-part", &["z-other"]);
        put(&trash, "folder", Some("/home/u/folder"));
        fs::write(trash.join("files/folder"), "").unwrap();
        move_to(&trash.join("files/folder"), &trash.join("aside"));
        fs::create_dir_all(trash.join("files/folder/open")).unwrap();
        fs::write(trash.join("files/folder/open/x"), "x").unwrap();
        fs::write(trash.join("files/folder/mine"), "x").unwrap();
        fs::set_permissions(
            trash.join("files/folder/open"),
            fs::Permissions::from_mode(0o777),
        )
        .unwrap();
        let done = empty(&scan(Some(trash.clone()), Vec::new(), uid), uid);
        assert!(!done.items[0].gone);
        assert!(!done.items[0].deleted.whole());
        assert!(done.items[1].gone);
        assert!(!gone(&trash.join("files/folder/open/x")));
        assert!(gone(&trash.join("files/folder/mine")));
        assert!(!gone(&trash.join("info/folder.trashinfo")));
        assert!(gone(&trash.join("info/z-other.trashinfo")));
    }

    #[test]
    fn an_item_without_info_goes_and_info_without_item_is_removed() {
        let (_temp, trash, uid) = home_with("empty-odd", &["lost"]);
        move_to(&trash.join("info/lost.trashinfo"), &trash.join("aside"));
        fs::write(trash.join("info/ghost.trashinfo"), "[Trash Info]\n").unwrap();
        age(&trash.join("info/ghost.trashinfo"), 25);
        symlink("/dev/null", trash.join("info/link.trashinfo")).unwrap();
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let done = empty(&found, uid);
        assert!(gone(&trash.join("files/lost")));
        assert!(gone(&trash.join("info/ghost.trashinfo")));
        assert_eq!(done.info_removed, [trash.join("info/ghost.trashinfo")]);
        assert!(!gone(&trash.join("info/link.trashinfo")));
    }

    /// Long enough for a later change to carry a later time, also on a kernel with coarse file times.
    fn let_time_pass() {
        std::thread::sleep(Duration::from_millis(30));
    }

    fn left_as_changed(item: &ItemDeleted) -> bool {
        !item.gone && item.deleted.files == 0 && item.deleted.left[0].why == delete::Why::Changed
    }

    #[test]
    fn an_item_written_to_after_the_scan_is_left() {
        let (_temp, trash, uid) = home_with("empty-written", &["a", "b"]);
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let_time_pass();
        fs::write(trash.join("files/a"), "not what was reviewed").unwrap();
        let done = empty(&found, uid);
        assert!(left_as_changed(&done.items[0]), "{:?}", done.items[0]);
        assert_eq!(
            fs::read_to_string(trash.join("files/a")).unwrap(),
            "not what was reviewed"
        );
        assert!(!gone(&trash.join("info/a.trashinfo")));
        assert!(done.items[1].gone);
    }

    #[test]
    fn a_new_file_that_took_a_reviewed_name_is_left() {
        let (temp, trash, uid) = home_with("empty-taken", &["a"]);
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let_time_pass();
        // Restored, and another file then trashed under the free name.
        move_to(&trash.join("files/a"), &temp.path().join("restored"));
        put(&trash, "a", Some("/home/u/another"));
        let done = empty(&found, uid);
        assert!(left_as_changed(&done.items[0]), "{:?}", done.items[0]);
        assert!(!gone(&trash.join("files/a")));
        assert!(!gone(&trash.join("info/a.trashinfo")));
    }

    #[test]
    fn a_trash_that_something_was_added_to_after_the_scan_is_left_alone() {
        let (_temp, trash, uid) = home_with("empty-later", &["a"]);
        fs::write(trash.join("info/ghost.trashinfo"), "[Trash Info]\n").unwrap();
        age(&trash.join("info/ghost.trashinfo"), 25);
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let_time_pass();
        put(&trash, "later", Some("/home/u/later"));
        let done = empty(&found, uid);
        assert!(left_as_changed(&done.items[0]), "{:?}", done.items[0]);
        assert!(done.info_removed.is_empty());
        for kept in ["files/a", "files/later", "info/ghost.trashinfo"] {
            assert!(!gone(&trash.join(kept)), "{kept}");
        }
    }

    #[test]
    fn a_files_folder_swapped_for_another_folder_is_refused() {
        let (temp, trash, uid) = home_with("empty-swapped", &["a"]);
        let precious = temp.path().join("precious");
        fs::create_dir(&precious).unwrap();
        fs::write(precious.join("a"), "keep").unwrap();
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let_time_pass();
        move_to(&trash.join("files"), &temp.path().join("aside"));
        move_to(&precious, &trash.join("files"));
        let done = empty(&found, uid);
        assert!(left_as_changed(&done.items[0]), "{:?}", done.items[0]);
        assert_eq!(fs::read_to_string(trash.join("files/a")).unwrap(), "keep");
    }

    #[test]
    fn a_link_in_the_trash_goes_alone() {
        let (temp, trash, uid) = home_with("empty-link", &["a"]);
        fs::write(temp.path().join("precious"), "keep").unwrap();
        symlink(temp.path().join("precious"), trash.join("files/link")).unwrap();
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        let done = empty(&found, uid);
        assert!(gone(&trash.join("files/a")) && gone(&trash.join("files/link")));
        assert_eq!(
            fs::read_to_string(temp.path().join("precious")).unwrap(),
            "keep"
        );
        assert_eq!(done.items.len(), 2);
    }

    #[test]
    fn a_files_folder_swapped_for_a_link_is_refused() {
        let (temp, trash, uid) = home_with("empty-linked", &["a"]);
        let precious = temp.path().join("precious");
        fs::create_dir(&precious).unwrap();
        fs::write(precious.join("a"), "keep").unwrap();
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        move_to(&trash.join("files"), &temp.path().join("aside"));
        symlink(&precious, trash.join("files")).unwrap();
        let done = empty(&found, uid);
        assert_eq!(fs::read_to_string(precious.join("a")).unwrap(), "keep");
        assert!(!done.items[0].gone);
        assert_eq!(done.items[0].deleted.left[0].why, delete::Why::Changed);
        assert!(!gone(&trash.join("info/a.trashinfo")));
    }

    #[test]
    fn another_folder_in_the_trashs_place_is_not_emptied() {
        let (temp, trash, uid) = home_with("empty-replaced", &["a"]);
        let found = scan(Some(trash.clone()), Vec::new(), uid);
        move_to(&trash, &temp.path().join("aside"));
        put(&trash, "a", Some("/home/u/new"));
        let done = empty(&found, uid);
        assert!(!gone(&trash.join("files/a")));
        assert!(!done.items[0].gone);
        assert_eq!(done.items[0].deleted.left[0].why, delete::Why::Changed);
    }

    #[test]
    fn a_bad_name_from_the_list_is_refused() {
        let (temp, trash, uid) = home_with("empty-bad", &["a"]);
        let mut found = scan(Some(trash.clone()), Vec::new(), uid);
        found.items[0].file_name = "..".into();
        found.info_without_item = vec![trash.join("info/..")];
        let done = empty(&found, uid);
        assert_eq!(done.items[0].deleted.left[0].why, delete::Why::BadName);
        assert!(done.info_removed.is_empty());
        assert!(!gone(&trash.join("files/a")) && !gone(temp.path()));
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the tests move entries of their own temporary Trash"
    )]
    fn move_to(from: &Path, to: &Path) {
        fs::rename(from, to).unwrap();
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_trash_that_others_can_write_to_is_named_and_not_listed() {
        for part in ["", "files", "info"] {
            let (_temp, trash, uid) = home_with("open-trash", &["a"]);
            let open = if part.is_empty() {
                trash.clone()
            } else {
                trash.join(part)
            };
            set_mode(&open, 0o775);
            let found = scan(Some(trash), Vec::new(), uid);
            assert!(found.items.is_empty(), "{part}: {:?}", found.items);
            assert_eq!(
                found.skipped,
                [Skipped {
                    path: open,
                    reason: SkipReason::BadTrash(BadTrash::OthersCanWrite)
                }],
                "{part}"
            );
        }
    }

    #[test]
    fn a_trashed_folder_that_others_can_write_to_says_so() {
        let (_temp, trash, uid) = home_with("open-item", &["a"]);
        fs::create_dir(trash.join("files/open")).unwrap();
        set_mode(&trash.join("files/open"), 0o775);
        let found = scan(Some(trash), Vec::new(), uid);
        let flags: Vec<_> = found
            .items
            .iter()
            .map(|item| (item.file_name.clone(), item.others_can_write))
            .collect();
        assert_eq!(flags, [("a".into(), false), ("open".into(), true)]);
    }

    /// Sets the file's time of writing to `hours` ago.
    fn age(path: &Path, hours: u64) {
        let then = std::time::SystemTime::now() - Duration::from_secs(hours * 60 * 60);
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(then).unwrap();
    }

    #[test]
    fn an_info_file_under_a_day_old_is_left_with_no_item() {
        let (_temp, trash, uid) = home_with("empty-young", &["a"]);
        for (name, hours) in [("arriving", 0), ("today", 23), ("stale", 25)] {
            let info = trash.join(format!("info/{name}.trashinfo"));
            fs::write(&info, "[Trash Info]\n").unwrap();
            age(&info, hours);
        }
        let done = empty(&scan(Some(trash.clone()), Vec::new(), uid), uid);
        assert_eq!(done.info_removed, [trash.join("info/stale.trashinfo")]);
        assert!(!gone(&trash.join("info/arriving.trashinfo")));
        assert!(!gone(&trash.join("info/today.trashinfo")));
    }
}
