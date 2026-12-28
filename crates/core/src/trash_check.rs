//! The full check of Move to Trash (WBS 9.6, decision 0023), run when the button is pressed: the quick rules, the
//! drive, a comparison with what the list showed, whether a Trash can be used, and one walk over everything inside, by
//! open handles, with no link followed and no mount crossed. Nothing is written.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustix::fs::{
    Access, AtFlags, Dir, FileType, Mode, OFlags, RawMode, ResolveFlags, StatxFlags, accessat,
    fstat, makedev, openat2, statat, statx,
};
use rustix::io::Errno;

use crate::block_device::{DevNumber, source_device};
use crate::delete::{MAX_DEPTH, OTHERS_CAN_WRITE, Stamp};
use crate::drive_check::{Machine, device_present, is_the_listed_mount};
use crate::drive_scan::holder;
use crate::mountinfo::{MountDetails, MountKind, mount_kind, reachable};
use crate::trash::{BadTrash, ItemKind};
use crate::trash_place::{Ground, Place, Resolved, failed, find_trash, is_missing, resolve};
use crate::trash_refusal::{Refusal, Why};
use crate::trash_rules::{Around, mount_of};
use crate::trash_task::Task;
use crate::user_dirs::main_folders;

/// What the list showed of the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub kind: ItemKind,
    /// Last changed, in seconds since 1970.
    pub changed: i64,
    /// The space on disk of a file; not compared for anything else.
    pub bytes: Option<u64>,
}

pub struct CheckRequest {
    /// The item, as the person sees its path.
    pub item: PathBuf,
    pub shown: Shown,
    /// The home folder, with every link already followed.
    pub home: PathBuf,
    pub home_trash: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME/user-dirs.dirs`.
    pub user_dirs: PathBuf,
    pub uid: u32,
    /// Every line of mountinfo.
    pub table: Vec<MountDetails>,
    pub machine: Arc<dyn Machine>,
}

/// An item that passed the check: only such an item can be moved, and only this module makes one.
pub struct Checked {
    pub(crate) item: PathBuf,
    pub(crate) name: OsString,
    pub(crate) kind: ItemKind,
    pub(crate) bytes: u64,
    pub(crate) items: u64,
    pub(crate) other_names: bool,
    pub(crate) stamp: Stamp,
    /// The parent folder's device and inode.
    pub(crate) parent: (u64, u64),
    pub(crate) mount: MountDetails,
    pub(crate) device: Option<DevNumber>,
    pub(crate) disks: Vec<DevNumber>,
    pub(crate) uid: u32,
    pub(crate) home: PathBuf,
    pub(crate) home_trash: Option<PathBuf>,
    pub(crate) main_folders: Vec<PathBuf>,
    pub(crate) machine: Arc<dyn Machine>,
}

impl Checked {
    pub fn item(&self) -> &Path {
        &self.item
    }

    pub fn kind(&self) -> ItemKind {
        self.kind
    }

    /// The space the item takes on disk, everything inside included.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// How many entries are inside it.
    pub fn items(&self) -> u64 {
        self.items
    }

    /// The item is a file with other names on the drive, or a folder with such a file inside: emptying the Trash may
    /// not free all of its space.
    pub fn other_names(&self) -> bool {
        self.other_names
    }
}

/// What the check found.
pub enum Checking {
    Ready(Box<Checked>),
    Refused(Refusal),
    /// Not what the list showed, or changed while it was checked.
    Changed,
    Stopped,
    DriveGone,
}

/// What one look at one entry gave.
#[derive(Debug, Clone, Copy)]
struct Look {
    folder: bool,
    uid: u32,
    mode: u32,
    mount_id: u64,
    device: u64,
    inode: u64,
    /// The space on disk.
    bytes: u64,
    /// How many names a file has.
    names: u32,
}

/// What everything inside the item must be like.
struct Expect {
    uid: u32,
    mount_id: u64,
    /// The device of the folder the item is in.
    device: u64,
}

/// Why an entry keeps the whole item where it is.
fn judge(found: &Look, expect: &Expect) -> Result<(), Why> {
    if found.uid != expect.uid {
        return Err(Why::NotYours);
    }
    if found.mount_id != expect.mount_id {
        return Err(Why::HoldsMount);
    }
    if found.device != expect.device {
        return Err(Why::OtherDevice);
    }
    if found.folder {
        if found.mode & OTHERS_CAN_WRITE != 0 {
            return Err(Why::OthersCanWrite);
        }
        // Without both, Clean up could not empty it.
        if found.mode & OWNER_WRITE_AND_ENTER != OWNER_WRITE_AND_ENTER {
            return Err(Why::OwnerCannotWrite);
        }
    }
    Ok(())
}

const OWNER_WRITE_AND_ENTER: u32 = 0o300;

/// Whether the rename out of `parent` into a Trash on `trash_device` could work at all.
fn may_leave(parent: &OwnedFd, parent_device: u64, trash_device: u64) -> Result<(), Why> {
    accessat(
        parent,
        ".",
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .map_err(|error| match error {
        Errno::ROFS => Why::ReadOnly,
        _ => Why::ParentNotWritable,
    })?;
    if parent_device != trash_device {
        return Err(Why::TrashOnOtherDevice);
    }
    Ok(())
}

/// Refuses when the drive whose top folder is `top`, at `point`, holds Windows.
fn no_windows(
    top: &OwnedFd,
    point: &Path,
    stop: &AtomicBool,
    beat: &AtomicU64,
) -> Result<(), Checking> {
    if has_windows(top, point, stop, beat)? {
        return Err(refused(Why::WindowsDrive, point));
    }
    Ok(())
}

/// Starts the check on a thread of its own.
pub fn start_check(request: CheckRequest) -> Task<Checking> {
    Task::start("trash-check", move |stop, beat| {
        check_watched(&request, stop, beat, &mut |_| {})
    })
}

/// [`start_check`] for a request that is itself made by looking at the disk: `build` runs on the check's thread, so a
/// drive that does not answer cannot hold up the caller. `item` is named in the refusal when the request cannot be built.
pub fn start_check_with(
    item: PathBuf,
    build: Box<dyn FnOnce() -> Result<CheckRequest, std::io::ErrorKind> + Send>,
) -> Task<Checking> {
    Task::start("trash-check", move |stop, beat| {
        beat.fetch_add(1, Ordering::Relaxed);
        match build() {
            Ok(request) => check_watched(&request, stop, beat, &mut |_| {}),
            Err(kind) => refused(Why::Failed(kind), &item),
        }
    })
}

/// The check, with a call before each entry inside the item is looked at, so that a test can change something then.
fn check_watched(
    request: &CheckRequest,
    stop: &AtomicBool,
    beat: &AtomicU64,
    looked: &mut dyn FnMut(&Path),
) -> Checking {
    match check(request, stop, beat, looked, &Place::device) {
        Ok(checked) => Checking::Ready(Box::new(checked)),
        Err(end) => end,
    }
}

fn refused(why: Why, path: &Path) -> Checking {
    Checking::Refused(Refusal {
        why,
        path: path.to_path_buf(),
    })
}

/// Stop asked for? Else one more step, before a call that may block.
fn step(stop: &AtomicBool, beat: &AtomicU64) -> Result<(), Checking> {
    if stop.load(Ordering::SeqCst) {
        return Err(Checking::Stopped);
    }
    beat.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// Two mounts of one drive: btrfs shows a device number of its own for each subvolume and one source.
pub(crate) fn same_drive(a: &MountDetails, b: &MountDetails) -> bool {
    a.mount.source == b.mount.source || a.device == b.device
}

/// The mounts in use: every local mount that one of `paths` goes through. Anything else may be a drive that is asleep, and
/// a network or FUSE mount is never touched.
pub(crate) fn drives_in_use<'a>(
    table: &[MountDetails],
    paths: impl IntoIterator<Item = &'a Path>,
) -> Vec<MountDetails> {
    let paths: Vec<&Path> = paths.into_iter().collect();
    reachable(table.to_vec())
        .into_iter()
        .filter(|mount| {
            mount_kind(&mount.mount) == MountKind::Local
                && paths
                    .iter()
                    .any(|path| path.starts_with(&mount.mount.point))
        })
        .collect()
}

/// The mounts that show all of `mount`'s drive and can be opened without touching another drive or a server: every
/// mount above their point is in use, or in memory.
fn whole_mounts(
    table: &[MountDetails],
    mount: &MountDetails,
    may_touch: &dyn Fn(&MountDetails) -> bool,
) -> Vec<MountDetails> {
    let table = reachable(table.to_vec());
    let allowed = |above: &MountDetails| {
        matches!(above.mount.fstype.as_str(), "tmpfs" | "ramfs")
            || (mount_kind(&above.mount) == MountKind::Local && may_touch(above))
    };
    table
        .iter()
        .filter(|whole| {
            whole.root == Path::new("/")
                && same_drive(whole, mount)
                && mount_kind(&whole.mount) == MountKind::Local
                && table.iter().all(|above| {
                    above.mount.point == whole.mount.point
                        || !whole.mount.point.starts_with(&above.mount.point)
                        || allowed(above)
                })
        })
        .cloned()
        .collect()
}

/// `user-dirs.dirs`, `None` when there is none. An error: it cannot be told what is protected, also when the file is on
/// a mount that may not be touched.
fn read_user_dirs(
    path: &Path,
    table: &[MountDetails],
    may_touch: &dyn Fn(&MountDetails) -> bool,
) -> Result<Option<Vec<u8>>, ()> {
    let real = match resolve(table, path, may_touch) {
        Resolved::Found(real) => real,
        Resolved::NotThere => return Ok(None),
        Resolved::Elsewhere | Resolved::CantTell => return Err(()),
    };
    let found = match fs::symlink_metadata(&real) {
        Ok(found) => found,
        Err(error) if is_missing(&error) => return Ok(None),
        Err(_) => return Err(()),
    };
    if !found.is_file() || found.len() > MAX_USER_DIRS {
        return Err(());
    }
    let mut text = Vec::new();
    File::open(&real)
        .and_then(|file| file.take(MAX_USER_DIRS).read_to_end(&mut text))
        .map_err(|_| ())?;
    Ok(Some(text))
}

/// The file is a few lines.
const MAX_USER_DIRS: u64 = 64 * 1024;

/// The home Trash with every link above it followed. `None` when there is none, or it leads to a mount that may not be
/// touched: then it is not on the item's mount. An error: it cannot be told where it is.
pub(crate) fn real_home_trash(
    table: &[MountDetails],
    home_trash: Option<&Path>,
    may_touch: &dyn Fn(&MountDetails) -> bool,
) -> Result<Option<PathBuf>, ()> {
    let Some((parent, name)) =
        home_trash.and_then(|trash| Some((trash.parent()?, trash.file_name()?)))
    else {
        return Ok(None);
    };
    match resolve(table, parent, may_touch) {
        Resolved::Found(parent) => Ok(Some(parent.join(name))),
        Resolved::Elsewhere | Resolved::NotThere => Ok(None),
        Resolved::CantTell => Err(()),
    }
}

/// Whether the top folder of a drive, at `point`, has `Windows/System32`, in any letter case. A top folder can be
/// long, so every entry is a beat and Stop is heard.
fn has_windows(
    top: &OwnedFd,
    point: &Path,
    stop: &AtomicBool,
    beat: &AtomicU64,
) -> Result<bool, Checking> {
    let cannot = |_: Errno| refused(Why::Unreadable, point);
    let Some(windows) = named(top, b"windows", point, stop, beat)? else {
        return Ok(false);
    };
    let windows = match open_below(top, Path::new(&windows)) {
        Ok(windows) => windows,
        // A link or a file of that name is not Windows.
        Err(Errno::NOTDIR | Errno::LOOP | Errno::XDEV) => return Ok(false),
        Err(error) => return Err(cannot(error)),
    };
    Ok(named(&windows, b"system32", point, stop, beat)?.is_some())
}

/// The name in `folder` that is `wanted` without letter case.
fn named(
    folder: &OwnedFd,
    wanted: &[u8],
    point: &Path,
    stop: &AtomicBool,
    beat: &AtomicU64,
) -> Result<Option<OsString>, Checking> {
    let cannot = |_: Errno| refused(Why::Unreadable, point);
    for entry in entries(folder).map_err(cannot)? {
        step(stop, beat)?;
        let entry = entry.map_err(cannot)?;
        let name = entry.file_name().to_bytes();
        if name.eq_ignore_ascii_case(wanted) {
            return Ok(Some(OsStr::from_bytes(name).to_os_string()));
        }
    }
    Ok(None)
}

/// The entries of an open folder. On a copy of the handle: `Dir::read_from` would open "." again, and ask for the
/// search right.
fn entries(folder: &OwnedFd) -> Result<Dir, Errno> {
    let copy = folder.try_clone().map_err(|_| Errno::MFILE)?;
    // A copy shares the handle's place in the list, which an earlier look left at the end.
    let mut entries = Dir::new(copy)?;
    entries.rewind();
    Ok(entries)
}

/// A folder below an open folder: no link followed on the way, no mount crossed, nothing leaves the folder.
pub(crate) fn open_below(start: &OwnedFd, inside: &Path) -> Result<OwnedFd, Errno> {
    let inside = if inside.as_os_str().is_empty() {
        Path::new(".")
    } else {
        inside
    };
    openat2(
        start,
        inside,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH
            | ResolveFlags::NO_XDEV
            | ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS,
    )
}

/// One look at `name` in `holder`, following no link and waking no automount.
fn look_at(holder: &OwnedFd, name: &OsStr) -> Result<Look, Errno> {
    let found = statx(
        holder,
        name,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::BASIC_STATS | StatxFlags::MNT_ID,
    )?;
    if found.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(Errno::NOSYS);
    }
    Ok(Look {
        folder: FileType::from_raw_mode(RawMode::from(found.stx_mode)) == FileType::Directory,
        uid: found.stx_uid,
        mode: u32::from(found.stx_mode),
        mount_id: found.stx_mnt_id,
        device: makedev(found.stx_dev_major, found.stx_dev_minor),
        inode: found.stx_ino,
        bytes: found.stx_blocks.saturating_mul(512),
        names: found.stx_nlink,
    })
}

fn check(
    request: &CheckRequest,
    stop: &AtomicBool,
    beat: &AtomicU64,
    looked: &mut dyn FnMut(&Path),
    device_of_trash: &dyn Fn(&Place) -> Result<u64, Errno>,
) -> Result<Checked, Checking> {
    let item = request.item.as_path();
    let table = &request.table;
    let machine = &*request.machine;
    step(stop, beat)?;
    let used = drives_in_use(table, [Path::new("/"), &request.home, item]);
    let may_touch = |mount: &MountDetails| used.iter().any(|one| same_drive(one, mount));
    let text = read_user_dirs(&request.user_dirs, table, &may_touch)
        .map_err(|()| refused(Why::UnknownMainFolders, &request.user_dirs))?;
    let main_folders = main_folders(text.as_deref(), &request.home);
    let mount = mount_of(
        item,
        &Around {
            home: &request.home,
            main_folders: &main_folders,
            home_trash: request.home_trash.as_deref(),
            table,
        },
    )
    .map_err(|why| refused(why, item))?;
    // The quick rules compared the path as given; with a link on the way the Trash is somewhere else.
    let home_trash =
        real_home_trash(table, request.home_trash.as_deref(), &may_touch).map_err(|()| {
            let path = request.home_trash.as_deref().unwrap_or(item);
            refused(Why::BadTrash(BadTrash::Unreadable), path)
        })?;
    if let Some(trash) = &home_trash
        && (item.starts_with(trash) || trash.starts_with(item))
    {
        return Err(refused(Why::Trash, item));
    }

    step(stop, beat)?;
    let point = mount.mount.point.clone();
    let device = source_device(&mount.mount.source, mount.device, &|source| {
        machine.device_at(source)
    });
    let disks = device
        .map(|device| machine.disks_below(device))
        .unwrap_or_default();
    // An error on a drive that is gone says so.
    let gone_or = |end: Checking| {
        if device_present(machine, &mount, device, &disks) && is_the_listed_mount(machine, &mount) {
            end
        } else {
            Checking::DriveGone
        }
    };
    let top = machine
        .open_folder(&point)
        .map_err(|_| gone_or(refused(Why::Unreadable, &point)))?;
    if !is_the_listed_mount(machine, &mount) {
        return Err(Checking::DriveGone);
    }
    step(stop, beat)?;
    no_windows(&top, &point, stop, beat).map_err(gone_or)?;
    // A mount that shows part of a drive: Windows is at the top of the drive, so a mount of all of it is looked at.
    if mount.root != Path::new("/") {
        for whole in whole_mounts(table, &mount, &may_touch) {
            step(stop, beat)?;
            let point = &whole.mount.point;
            // One that does not open is left; with none that does, there is nothing more to look at (decision 0023).
            if let Ok(top) = machine.open_folder(point) {
                no_windows(&top, point, stop, beat).map_err(gone_or)?;
                break;
            }
        }
    }

    step(stop, beat)?;
    let (Some(parent_path), Some(name)) = (item.parent(), item.file_name()) else {
        return Err(refused(Why::BadPath, item));
    };
    let inside = parent_path
        .strip_prefix(&point)
        .map_err(|_| refused(Why::BadPath, item))?;
    let parent = open_below(&top, inside).map_err(|error| {
        gone_or(match error {
            Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::XDEV => Checking::Changed,
            Errno::ACCESS | Errno::PERM => refused(Why::Unreadable, parent_path),
            other => refused(failed(other), parent_path),
        })
    })?;
    let cannot_look = |error: Errno, path: &Path| {
        gone_or(match error {
            Errno::NOENT => Checking::Changed,
            Errno::ACCESS | Errno::PERM => refused(Why::Unreadable, path),
            other => refused(failed(other), path),
        })
    };
    let parent_stat = fstat(&parent).map_err(|error| cannot_look(error, parent_path))?;
    let found = look_at(&parent, name).map_err(|error| cannot_look(error, item))?;
    let stamp =
        Stamp::of(parent.as_fd(), Path::new(name)).map_err(|error| cannot_look(error, item))?;
    let now = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|error| cannot_look(error, item))?;
    let kind = kind_of(FileType::from_raw_mode(now.st_mode));
    let shown = &request.shown;
    if kind != shown.kind
        || now.st_mtime != shown.changed
        || (kind == ItemKind::File && shown.bytes.is_some_and(|bytes| bytes != found.bytes))
    {
        return Err(Checking::Changed);
    }

    step(stop, beat)?;
    let trash = find_trash(
        &Ground {
            top: &top,
            point: &point,
            mount_id: mount.id,
            home_trash,
            uid: request.uid,
        },
        false,
    )
    .map_err(|refusal| gone_or(Checking::Refused(refusal)))?;

    let trash_device = device_of_trash(&trash).map_err(|error| cannot_look(error, parent_path))?;
    may_leave(&parent, parent_stat.st_dev, trash_device)
        .map_err(|why| gone_or(refused(why, parent_path)))?;

    step(stop, beat)?;
    let protected = protected(request, &main_folders, &mount, &may_touch)
        .map_err(|path| gone_or(refused(Why::UnknownMainFolders, &path)))?;
    let expect = Expect {
        uid: request.uid,
        mount_id: mount.id,
        device: parent_stat.st_dev,
    };
    let mut walk = Walk {
        expect,
        protected,
        stop,
        beat,
        looked,
        linked: HashMap::new(),
        bytes: 0,
        items: 0,
    };
    match walk.run(&parent, name, item) {
        Ok(()) => {}
        Err(Checking::Refused(refusal)) => return Err(gone_or(Checking::Refused(refusal))),
        Err(end) => return Err(gone_or(end)),
    }
    let (bytes, items) = (walk.bytes, walk.items);
    let other_names = walk.linked.values().any(|(names, seen)| seen < names);

    // What was walked is still what was compared.
    let after =
        Stamp::of(parent.as_fd(), Path::new(name)).map_err(|error| cannot_look(error, item))?;
    if after != stamp {
        return Err(gone_or(Checking::Changed));
    }
    if !device_present(machine, &mount, device, &disks) || !is_the_listed_mount(machine, &mount) {
        return Err(Checking::DriveGone);
    }
    Ok(Checked {
        item: item.to_path_buf(),
        name: name.to_os_string(),
        kind,
        bytes,
        items,
        other_names,
        stamp,
        parent: (parent_stat.st_dev, parent_stat.st_ino),
        mount,
        device,
        disks,
        uid: request.uid,
        home: request.home.clone(),
        home_trash: request.home_trash.clone(),
        main_folders,
        machine: Arc::clone(&request.machine),
    })
}

fn kind_of(kind: FileType) -> ItemKind {
    match kind {
        FileType::RegularFile => ItemKind::File,
        FileType::Directory => ItemKind::Folder,
        FileType::Symlink => ItemKind::Link,
        _ => ItemKind::Other,
    }
}

/// A folder that is never moved, known by its device and inode: what to say when the item is it, and when it is inside.
type Protected = HashMap<(u64, u64), (Why, Why)>;

/// The identities of the protected folders on the item's drive. Which are on it is told from the mount table; one that is
/// elsewhere or not there is left out. An error names one that cannot be told.
fn protected(
    request: &CheckRequest,
    main_folders: &[PathBuf],
    item_mount: &MountDetails,
    may_touch: &dyn Fn(&MountDetails) -> bool,
) -> Result<Protected, PathBuf> {
    let table = reachable(request.table.clone());
    let main = main_folders
        .iter()
        .map(|folder| (folder.as_path(), Why::MainFolder, Why::HoldsMainFolder));
    let home = [(request.home.as_path(), Why::Home, Why::HoldsHome)];
    let trash = request
        .home_trash
        .as_deref()
        .map(|trash| (trash, Why::Trash, Why::Trash));
    let mut known = Protected::new();
    for (path, itself, inside) in main.chain(home).chain(trash) {
        let cannot_tell = || path.to_path_buf();
        let real = match resolve(&request.table, path, may_touch) {
            Resolved::Found(real) => real,
            Resolved::Elsewhere | Resolved::NotThere => continue,
            Resolved::CantTell => return Err(cannot_tell()),
        };
        let Some(mount) = holder(&table, &real) else {
            return Err(cannot_tell());
        };
        if !same_drive(mount, item_mount) {
            continue;
        }
        match fs::symlink_metadata(&real) {
            Ok(found) => {
                known.insert((found.dev(), found.ino()), (itself, inside));
            }
            Err(error) if is_missing(&error) => {}
            Err(_) => return Err(cannot_tell()),
        }
    }
    Ok(known)
}

/// A folder that has been entered.
struct Open {
    handle: OwnedFd,
    path: PathBuf,
    /// What is still to look at in it.
    names: Vec<OsString>,
}

/// The walk over everything inside the item.
struct Walk<'a> {
    expect: Expect,
    protected: Protected,
    stop: &'a AtomicBool,
    beat: &'a AtomicU64,
    looked: &'a mut dyn FnMut(&Path),
    /// Files with several names, counted once: how many names each has, and how many of them were met in the item.
    linked: HashMap<(u64, u64), (u32, u32)>,
    bytes: u64,
    items: u64,
}

impl Walk<'_> {
    fn run(&mut self, parent: &OwnedFd, name: &OsStr, item: &Path) -> Result<(), Checking> {
        // A list of open folders of its own, so no depth of tree can overflow the call stack.
        let mut entered: Vec<Open> = Vec::new();
        entered.extend(self.visit(parent, name, item.to_path_buf(), 0)?);
        loop {
            let level = entered.len();
            let Some(folder) = entered.last_mut() else {
                return Ok(());
            };
            let Some(name) = folder.names.pop() else {
                entered.pop();
                continue;
            };
            let path = folder.path.join(&name);
            (self.looked)(&path);
            let child = self.visit(&folder.handle, &name, path, level)?;
            entered.extend(child);
        }
    }

    /// Looks at one entry and counts it. A folder is returned open.
    fn visit(
        &mut self,
        holder: &OwnedFd,
        name: &OsStr,
        path: PathBuf,
        level: usize,
    ) -> Result<Option<Open>, Checking> {
        step(self.stop, self.beat)?;
        let found = match look_at(holder, name) {
            Ok(found) => found,
            // Gone since it was listed: the folder it was in has changed, which the Stamp says of the item itself.
            Err(Errno::NOENT) if level > 0 => return Ok(None),
            Err(error) => return Err(cannot(error, &path)),
        };
        if let Some(&(itself, inside)) = self.protected.get(&(found.device, found.inode)) {
            return Err(refused(if level == 0 { itself } else { inside }, &path));
        }
        judge(&found, &self.expect).map_err(|why| refused(why, &path))?;
        let first = if found.folder || found.names <= 1 {
            true
        } else {
            let entry = self
                .linked
                .entry((found.device, found.inode))
                .or_insert((found.names, 0));
            entry.1 = entry.1.saturating_add(1);
            entry.1 == 1
        };
        if first {
            self.bytes = self.bytes.saturating_add(found.bytes);
        }
        if level > 0 {
            self.items += 1;
        }
        if !found.folder {
            return Ok(None);
        }
        // The same limit as deleting, so that Clean up can empty what is moved.
        if level >= MAX_DEPTH {
            return Err(refused(Why::TooDeep, &path));
        }
        step(self.stop, self.beat)?;
        let handle = open_seen(holder, name, &found, &path)?;
        let mut names = Vec::new();
        for entry in entries(&handle).map_err(|error| cannot(error, &path))? {
            step(self.stop, self.beat)?;
            let entry = entry.map_err(|error| cannot(error, &path))?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(name).to_os_string());
            }
        }
        Ok(Some(Open {
            handle,
            path,
            names,
        }))
    }
}

/// Opens the folder that was looked at: one that took its name since is not walked.
fn open_seen(
    holder: &OwnedFd,
    name: &OsStr,
    seen: &Look,
    path: &Path,
) -> Result<OwnedFd, Checking> {
    let handle = open_below(holder, Path::new(name)).map_err(|error| cannot(error, path))?;
    let opened = fstat(&handle).map_err(|error| cannot(error, path))?;
    if (opened.st_dev, opened.st_ino) != (seen.device, seen.inode) {
        return Err(Checking::Changed);
    }
    Ok(handle)
}

/// An error inside the item.
fn cannot(error: Errno, path: &Path) -> Checking {
    match error {
        Errno::NOENT | Errno::NOTDIR | Errno::LOOP => Checking::Changed,
        Errno::XDEV => refused(Why::HoldsMount, path),
        Errno::ACCESS | Errno::PERM => refused(Why::Unreadable, path),
        other => refused(failed(other), path),
    }
}

#[cfg(test)]
pub(crate) mod tests;
