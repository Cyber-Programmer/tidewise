//! Reading one folder for the browsing screen (decision 0023, amendment 9.2b), on a worker thread of its own, with
//! Stop. The list comes at once (names, file sizes, last changed); a folder's size comes from the finished scan where
//! it kept it, and is otherwise measured by the scanner while the list is already on screen.
//!
//! - **Safe opening:** from the mount's own folder, no link followed, no mount crossed, checked to be the expected
//!   mount. A link is shown with where it points and is never followed.
//! - **Handles:** every folder opened here is closed before the last message is sent, after Stop or an error too: an
//!   open handle would make ejecting the drive fail as "busy".
//! - **Memory:** only this folder's entries are held, at most [`MOST_HELD`]; the screen gets at most `SHOWN_MOST`.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use rustix::fs::{
    Access as Want, AtFlags, Dir, FileType, Mode, OFlags, RawMode, ResolveFlags, StatxFlags,
    accessat, openat2, readlinkat, statx,
};
use rustix::io::Errno;
use tidewise_scan::{Ask, Ended, scan};

use crate::drive_check::{Machine, device_present, is_the_listed_mount};
use crate::drives::{Drive, DriveKey, LeftOut};
use crate::folder_entries::{Access, Chosen, Entry, Kind, Size, choose};
use crate::folder_known::KnownSize;
use crate::folder_places::{Place, Surroundings, place_of};
use crate::mountinfo::{MountDetails, mount_points_below};
use crate::scan_plan::{SameFiles, Skip};

/// The most entries of one folder held at a time. A folder with more says so ("and more items").
pub const MOST_HELD: usize = 500_000;

/// The name of the selected entry, shared with the worker so a later list keeps it.
pub type Pin = Arc<Mutex<Option<Vec<u8>>>>;

/// What to read.
pub struct ReadRequest {
    pub drive: Drive,
    /// The folder, as a path the person sees.
    pub folder: PathBuf,
    /// Every reachable mount of the machine.
    pub table: Vec<MountDetails>,
    /// Every listed drive and the points of its mounts.
    pub drives: Vec<(DriveKey, Vec<PathBuf>)>,
    pub same: Vec<SameFiles>,
    /// Folders left out of a scanned mount (they are also left out when a folder is measured).
    pub skips: Vec<Skip>,
    pub left_out: Vec<LeftOut>,
    /// The sizes of the subfolders from the finished scan, when it has them for this folder.
    pub known: Option<HashMap<Vec<u8>, KnownSize>>,
    /// The whole size of each scanned mount of this drive, by point.
    pub mount_sizes: Vec<(PathBuf, KnownSize)>,
    pub machine: Arc<dyn Machine>,
    pub pin: Pin,
}

/// What the screen is given of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub chosen: Chosen,
    /// Every entry of the folder, shown or not.
    pub entries: usize,
    /// The known sizes of all of them added up.
    pub bytes: u64,
    /// Some folder is still being measured.
    pub measuring: bool,
    /// Some size comes from the finished scan and not from a look made now.
    pub from_scan: bool,
    /// The folder has more entries than are held.
    pub cut: bool,
    /// The selected name is no longer in the folder.
    pub pinned_gone: bool,
    /// Something could not be read or looked at: the list is what was read, and the totals say "at least".
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadEnd {
    Done,
    Stopped,
    /// The folder is not there (any more), the drive is.
    NotThere,
    /// The folder is there and cannot be read.
    CantRead,
    /// The mount or its block device vanished: nothing of it is shown.
    DriveGone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadEvent {
    /// The list, at once.
    Listed(Listing),
    /// The list again, with the folders measured.
    Measured(Listing),
    /// The last event, always sent, after every handle was closed.
    Ended(ReadEnd),
}

/// A folder being read.
pub struct FolderRead {
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    events: Receiver<ReadEvent>,
}

impl FolderRead {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// What has arrived since the last call.
    pub fn events(&self) -> Vec<ReadEvent> {
        self.events.try_iter().collect()
    }

    /// Waits for the worker and gives every event not yet taken.
    pub fn finish(mut self) -> Vec<ReadEvent> {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.events()
    }
}

impl Drop for FolderRead {
    /// Closing the screen stops the read; nothing is waited for.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the read on a thread of its own. `wake` is called after every event.
pub fn start_folder_read(
    request: ReadRequest,
    stop: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send>,
) -> FolderRead {
    let (sender, events) = channel();
    let worker_stop = Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("folder-read".to_string())
        .spawn(move || {
            let send = |event: ReadEvent| {
                let _ = sender.send(event);
                wake();
            };
            // Every handle lives inside `read`: they are all closed before the last event is sent.
            let end = read(&request, &worker_stop, &send);
            send(ReadEvent::Ended(end));
        })
        .ok();
    FolderRead {
        worker,
        stop,
        events,
    }
}

/// The deepest mount that holds a path: what a person sees there.
fn holder<'a>(table: &'a [MountDetails], path: &Path) -> Option<&'a MountDetails> {
    table
        .iter()
        .filter(|mount| path.starts_with(&mount.mount.point))
        .max_by_key(|mount| mount.mount.point.as_os_str().len())
}

/// A folder below an open folder: no link followed on the way, no mount crossed, nothing leaves the folder.
fn open_below(start: &OwnedFd, inside: &Path, flags: OFlags) -> Result<OwnedFd, Errno> {
    let inside = if inside.as_os_str().is_empty() {
        Path::new(".")
    } else {
        inside
    };
    openat2(
        start,
        inside,
        flags | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH
            | ResolveFlags::NO_XDEV
            | ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS,
    )
}

/// `STATX_MNT_ID` (Linux 5.8), as `crates/scan` has it.
const STATX_MNT_ID: u32 = 0x1000;

fn read(request: &ReadRequest, stop: &AtomicBool, send: &dyn Fn(ReadEvent)) -> ReadEnd {
    if stop.load(Ordering::SeqCst) {
        return ReadEnd::Stopped;
    }
    let machine = &*request.machine;
    let Some(mount) = holder(&request.table, &request.folder) else {
        return ReadEnd::NotThere;
    };
    let device = request.drive.device;
    let disks = device
        .map(|device| machine.disks_below(device))
        .unwrap_or_default();
    // Is the drive still there, by a fresh look at its path and its block device?
    let there =
        || device_present(machine, mount, device, &disks) && is_the_listed_mount(machine, mount);
    let missing = |why: ReadEnd| if there() { why } else { ReadEnd::DriveGone };

    let Ok(start) = machine.open_folder(&mount.mount.point) else {
        return missing(ReadEnd::CantRead);
    };
    if !is_the_listed_mount(machine, mount) {
        return ReadEnd::DriveGone;
    }
    let Ok(inside) = request.folder.strip_prefix(&mount.mount.point) else {
        return ReadEnd::NotThere;
    };
    // The mount's own folder is already open; looking "." up in it would ask for the search right, which a folder
    // that can be listed but not searched does not give.
    let opened = if inside.as_os_str().is_empty() {
        start.try_clone().map_err(|_| Errno::MFILE)
    } else {
        open_below(&start, inside, OFlags::RDONLY)
    };
    let dir = match opened {
        Ok(dir) => dir,
        Err(Errno::ACCESS | Errno::PERM) => return missing(ReadEnd::CantRead),
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::XDEV) => {
            return missing(ReadEnd::NotThere);
        }
        Err(_) => return missing(ReadEnd::CantRead),
    };
    // The folder is on the mount that was listed.
    match statx(
        &dir,
        c"",
        AtFlags::EMPTY_PATH,
        StatxFlags::from_bits_retain(STATX_MNT_ID),
    ) {
        Ok(found) if found.stx_mask & STATX_MNT_ID != 0 && found.stx_mnt_id == mount.id => {}
        _ => return ReadEnd::DriveGone,
    }

    let around = Surroundings {
        table: &request.table,
        this_drive: &request.drive.key,
        drives: &request.drives,
        same: &request.same,
        skips: &request.skips,
        left_out: &request.left_out,
    };
    // The names directly in this folder that are mount points: decided from the table, before any look at them.
    let mounts_here: HashSet<Vec<u8>> = request
        .table
        .iter()
        .filter(|mount| mount.mount.point.parent() == Some(request.folder.as_path()))
        .filter_map(|mount| mount.mount.point.file_name())
        .map(|name| name.as_bytes().to_vec())
        .collect();
    let mut all: Vec<Entry> = Vec::new();
    let (mut over, mut cut, mut trouble) = (0_usize, false, false);
    // `Dir::new` on a copy of the handle: `Dir::read_from` would open "." again and ask for the search right.
    let Ok(names) = dir
        .try_clone()
        .map_err(|_| ())
        .and_then(|copy| Dir::new(copy).map_err(|_| ()))
    else {
        return missing(ReadEnd::CantRead);
    };
    for found in names {
        if stop.load(Ordering::SeqCst) {
            return ReadEnd::Stopped;
        }
        let Ok(found) = found else {
            trouble = true;
            break;
        };
        let name = found.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if all.len() >= MOST_HELD {
            cut = true;
            over = over.saturating_add(1);
            continue;
        }
        match entry_of(&dir, name, request, &around, &mounts_here) {
            Looked::Entry(entry) => all.push(*entry),
            Looked::Gone => {}
            Looked::Trouble => trouble = true,
            Looked::Partial(entry) => {
                trouble = true;
                all.push(*entry);
            }
        }
    }
    if trouble && !there() {
        return ReadEnd::DriveGone;
    }
    let pinned = |dir: &OwnedFd, all: &[Entry]| pinned_gone(dir, &request.pin, all, &mounts_here);
    send(ReadEvent::Listed(listing(
        &all,
        over,
        cut,
        &request.pin,
        pinned(&dir, &all),
        trouble,
    )));

    let plan = measure_plan(request.known.is_some(), &all);
    if plan != MeasurePlan::Nothing {
        let stopped = measure(&dir, &mut all, &plan, request, stop);
        send(ReadEvent::Measured(listing(
            &all,
            over,
            cut,
            &request.pin,
            pinned(&dir, &all),
            trouble,
        )));
        if stopped {
            return ReadEnd::Stopped;
        }
    }
    if there() {
        ReadEnd::Done
    } else {
        ReadEnd::DriveGone
    }
}

/// How the folders still without a size are measured.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MeasurePlan {
    Nothing,
    /// One scan of the whole folder: the finished scan knew nothing about it.
    Whole,
    /// The finished scan knew this folder: only the folders it did not know, each by itself.
    Each(Vec<Vec<u8>>),
}

fn measure_plan(scan_knew_the_folder: bool, all: &[Entry]) -> MeasurePlan {
    let unknown: Vec<Vec<u8>> = all
        .iter()
        .filter(|entry| entry.size == Size::Measuring)
        .map(|entry| entry.name.clone())
        .collect();
    if unknown.is_empty() {
        MeasurePlan::Nothing
    } else if scan_knew_the_folder {
        MeasurePlan::Each(unknown)
    } else {
        MeasurePlan::Whole
    }
}

/// What one look at one name found.
enum Looked {
    Entry(Box<Entry>),
    /// It vanished between being listed and being looked at.
    Gone,
    /// An error that is not "gone": the drive is checked afterwards.
    Trouble,
    /// An entry, but something about it could not be looked at.
    Partial(Box<Entry>),
}

fn entry_of(
    dir: &OwnedFd,
    name: &CStr,
    request: &ReadRequest,
    around: &Surroundings<'_>,
    mounts_here: &HashSet<Vec<u8>>,
) -> Looked {
    // A mount point that is not this drive's is never touched: a dead network or FUSE mount can block for ever.
    // Where it leads is decided from the mount table alone.
    if mounts_here.contains(name.to_bytes()) {
        let path = request.folder.join(OsStr::from_bytes(name.to_bytes()));
        let place = place_of(&path, around);
        if place != Place::Plain {
            return Looked::Entry(Box::new(Entry {
                name: name.to_bytes().to_vec(),
                kind: Kind::Folder,
                size: Size::Unknown,
                items: None,
                changed: None,
                place,
                access: Access::Open,
                from_scan: false,
            }));
        }
    }
    let found = match statx(
        dir,
        name,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::BASIC_STATS,
    ) {
        Ok(found) => found,
        Err(Errno::NOENT) => return Looked::Gone,
        Err(_) => return Looked::Trouble,
    };
    let bytes = name.to_bytes();
    let own = found.stx_blocks.saturating_mul(512);
    let mut entry = Entry {
        name: bytes.to_vec(),
        kind: Kind::Other,
        size: Size::Unknown,
        items: None,
        changed: Some(found.stx_mtime.tv_sec),
        place: Place::Plain,
        access: Access::Open,
        from_scan: false,
    };
    match FileType::from_raw_mode(RawMode::from(found.stx_mode)) {
        FileType::RegularFile => {
            entry.kind = Kind::File;
            entry.size = Size::Known {
                bytes: own,
                at_least: false,
            };
        }
        FileType::Symlink => {
            let target = readlinkat(dir, name, Vec::new()).map(|target| target.to_bytes().to_vec());
            entry.kind = Kind::Link(target.unwrap_or_default());
        }
        FileType::Directory => {
            entry.kind = Kind::Folder;
            if !folder_entry(&mut entry, dir, name, found.stx_uid, request, around) {
                return Looked::Partial(Box::new(entry));
            }
        }
        _ => {}
    }
    Looked::Entry(Box::new(entry))
}

/// What a folder is, whether the person may open it and how big it is. `false`: it could not be looked at fully.
fn folder_entry(
    entry: &mut Entry,
    dir: &OwnedFd,
    name: &CStr,
    owner: u32,
    request: &ReadRequest,
    around: &Surroundings<'_>,
) -> bool {
    let path = request.folder.join(OsStr::from_bytes(name.to_bytes()));
    entry.place = place_of(&path, around);
    if entry.place != Place::Plain {
        return true;
    }
    // A mount of this very drive: its whole size comes from its own scan, if there was one.
    if request.table.iter().any(|mount| mount.mount.point == path) {
        if let Some((_, size)) = request.mount_sizes.iter().find(|(point, _)| *point == path) {
            entry.size = Size::Known {
                bytes: size.bytes,
                at_least: size.at_least,
            };
            entry.items = Some(size.items);
            entry.from_scan = true;
        }
        return true;
    }
    let readable = accessat(
        dir,
        name,
        Want::READ_OK | Want::EXEC_OK,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::EACCESS,
    );
    match readable {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(Errno::ACCESS | Errno::PERM) => {
            entry.access = if owner == 0 {
                Access::Administrator
            } else {
                Access::Owner
            };
            return true;
        }
        // Anything else (EIO, ...) says the folder could not be checked: it is listed, but the list is partial.
        Err(_) => {
            entry.size = Size::Unknown;
            return false;
        }
    }
    match request
        .known
        .as_ref()
        .and_then(|known| known.get(name.to_bytes()))
    {
        Some(size) => {
            entry.size = Size::Known {
                bytes: size.bytes,
                at_least: size.at_least,
            };
            entry.items = Some(size.items);
            entry.from_scan = true;
        }
        None => entry.size = Size::Measuring,
    }
    true
}

/// The folders of the plan that lie inside `base`, opened for `Ask::skip` (what another mount counts is left out).
fn skips_inside(dir: &OwnedFd, base: &Path, request: &ReadRequest) -> Vec<OwnedFd> {
    request
        .skips
        .iter()
        .filter_map(|skip| skip.path.strip_prefix(base).ok())
        .filter(|inside| !inside.as_os_str().is_empty())
        .filter_map(|inside| open_below(dir, inside, OFlags::PATH).ok())
        .collect()
}

/// One scan of `dir`, one level kept, leaving out the skips of the plan inside `base`. `None`: stopped or refused.
fn scan_of(
    dir: &OwnedFd,
    base: &Path,
    request: &ReadRequest,
    stop: &AtomicBool,
) -> Option<tidewise_scan::Scan> {
    let skips = skips_inside(dir, base, request);
    let ask = Ask {
        skip: skips.iter().map(AsFd::as_fd).collect(),
        mount_points: mount_points_below(&request.table, base),
        keep_levels: 1,
        progress_every: u64::MAX,
        ..Ask::default()
    };
    let found = scan(dir.as_fd(), &ask, stop, &mut |_| {});
    drop(ask);
    drop(skips);
    match found {
        Ok(scan) if scan.ended != Ended::Stopped => Some(scan),
        _ => None,
    }
}

/// Measures the folders still marked `Measuring`: one scan of the whole folder, or, when the finished scan knew this
/// folder, only the folders it did not know, each by itself. Returns `true` when it was stopped.
fn measure(
    dir: &OwnedFd,
    all: &mut [Entry],
    plan: &MeasurePlan,
    request: &ReadRequest,
    stop: &AtomicBool,
) -> bool {
    match plan {
        MeasurePlan::Nothing => false,
        MeasurePlan::Whole => {
            let scan = scan_of(dir, &request.folder, request, stop);
            let stopped = scan.is_none() && stop.load(Ordering::SeqCst);
            let at_least = scan.as_ref().is_some_and(|scan| !scan.complete());
            // The kept folders by name, once, for every entry (not a search per entry).
            let by_name: HashMap<&[u8], &tidewise_scan::Folder> = scan
                .iter()
                .flat_map(|scan| scan.folders.iter())
                .filter(|folder| folder.level == 1)
                .map(|folder| (folder.name.as_slice(), folder))
                .collect();
            for entry in all.iter_mut().filter(|entry| entry.size == Size::Measuring) {
                match by_name.get(entry.name.as_slice()) {
                    Some(folder) => {
                        entry.size = Size::Known {
                            bytes: folder.size.bytes,
                            at_least,
                        };
                        entry.items = Some(folder.size.items);
                    }
                    None => entry.size = Size::Unknown,
                }
            }
            stopped || stop.load(Ordering::SeqCst)
        }
        MeasurePlan::Each(names) => {
            let wanted: HashSet<&[u8]> = names.iter().map(Vec::as_slice).collect();
            for entry in all.iter_mut().filter(|entry| {
                entry.size == Size::Measuring && wanted.contains(entry.name.as_slice())
            }) {
                if stop.load(Ordering::SeqCst) {
                    entry.size = Size::Unknown;
                    continue;
                }
                let inside = request.folder.join(OsStr::from_bytes(&entry.name));
                let sized = CString::new(entry.name.clone())
                    .ok()
                    .and_then(|name| {
                        open_below(
                            dir,
                            Path::new(OsStr::from_bytes(name.to_bytes())),
                            OFlags::RDONLY,
                        )
                        .ok()
                    })
                    .and_then(|sub| {
                        let scan = scan_of(&sub, &inside, request, stop)?;
                        let top = scan.folders.iter().find(|folder| folder.level == 0)?;
                        Some((top.size, !scan.complete()))
                    });
                match sized {
                    Some((size, at_least)) => {
                        entry.size = Size::Known {
                            bytes: size.bytes,
                            at_least,
                        };
                        entry.items = Some(size.items);
                    }
                    None => entry.size = Size::Unknown,
                }
            }
            stop.load(Ordering::SeqCst)
        }
    }
}

/// Does the selected name need a look to know whether it is still there? A name in the list was just seen, and a name
/// in `mounts_here` is a mount point decided from the table: neither is looked at again.
fn needs_a_look(name: &[u8], all: &[Entry], mounts_here: &HashSet<Vec<u8>>) -> bool {
    !mounts_here.contains(name) && !all.iter().any(|entry| entry.name == name)
}

/// Is the selected name no longer in the folder?
fn pinned_gone(dir: &OwnedFd, pin: &Pin, all: &[Entry], mounts_here: &HashSet<Vec<u8>>) -> bool {
    let Some(name) = pin.lock().ok().and_then(|pinned| pinned.clone()) else {
        return false;
    };
    if !needs_a_look(&name, all, mounts_here) {
        return false;
    }
    let Ok(name) = CString::new(name) else {
        return false;
    };
    matches!(
        statx(
            dir,
            &name,
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
            StatxFlags::TYPE
        ),
        Err(Errno::NOENT)
    )
}

fn listing(
    all: &[Entry],
    over: usize,
    cut: bool,
    pin: &Pin,
    pinned_gone: bool,
    partial: bool,
) -> Listing {
    let pinned = pin.lock().ok().and_then(|pinned| pinned.clone());
    let bytes = all
        .iter()
        .filter_map(|entry| match entry.size {
            Size::Known { bytes, .. } => Some(bytes),
            _ => None,
        })
        .fold(0_u64, u64::saturating_add);
    let mut chosen = choose(all, pinned.as_deref());
    if pinned_gone && let Some(name) = &pinned {
        chosen.entries.retain(|entry| entry.name != *name);
    }
    if over > 0
        && let Some(more) = &mut chosen.more
    {
        more.count = more.count.saturating_add(over);
    }
    Listing {
        chosen,
        entries: all.len().saturating_add(over),
        bytes,
        measuring: all.iter().any(|entry| entry.size == Size::Measuring),
        from_scan: all.iter().any(|entry| entry.from_scan),
        cut,
        pinned_gone,
        partial,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use tidewise_scan::MountId;

    use super::*;
    use crate::drive_check::RealMachine;
    use crate::drives::{Role, Space};
    use crate::folder_entries::{Access, Kind, SHOWN_MOST, Size};
    use crate::folder_places::Place;
    use crate::mountinfo::Mount;
    use crate::testing::TempDir;

    fn put(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn is_root() -> bool {
        std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").unwrap()) == 0
    }

    fn machine() -> RealMachine {
        RealMachine {
            sys: "/nonexistent-sys".into(),
        }
    }

    fn here() -> DriveKey {
        DriveKey::Source("/dev/sdz1".into())
    }

    /// A real folder as a mount: the ID is the one the kernel gives its file system.
    fn mount_at(point: &Path, fstype: &str, id: Option<u64>) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: point.to_path_buf(),
                fstype: fstype.into(),
                source: "/dev/sdz1".into(),
            },
            id: id.unwrap_or_else(|| machine().mount_ids(point).unwrap().0),
            parent_id: 1,
            device: (8, 17),
            root: "/".into(),
        }
    }

    struct Setup {
        _temp: TempDir,
        root: PathBuf,
        request: ReadRequest,
    }

    /// An empty folder that is a whole drive; the request reads it.
    fn setup() -> Setup {
        let temp = TempDir::new("folder-read");
        let root = fs::canonicalize(temp.path()).unwrap();
        let mount = mount_at(&root, "ext4", None);
        let request = ReadRequest {
            drive: Drive {
                key: here(),
                role: Role::Other,
                name: "Drive".into(),
                usb: false,
                btrfs: false,
                unverified: false,
                device: None,
                mounts: vec![mount.clone()],
                space: Some(Space::default()),
                answered: true,
            },
            folder: root.clone(),
            table: vec![mount],
            drives: vec![(here(), vec![root.clone()])],
            same: Vec::new(),
            skips: Vec::new(),
            left_out: Vec::new(),
            known: None,
            mount_sizes: Vec::new(),
            machine: Arc::new(machine()),
            pin: Arc::default(),
        };
        Setup {
            _temp: temp,
            root,
            request,
        }
    }

    fn read(request: ReadRequest) -> Vec<ReadEvent> {
        start_folder_read(request, Arc::new(AtomicBool::new(false)), Box::new(|| {})).finish()
    }

    fn listed(events: &[ReadEvent]) -> &Listing {
        match events.first() {
            Some(ReadEvent::Listed(listing)) => listing,
            other => panic!("expected the list first, got {other:?}"),
        }
    }

    fn measured(events: &[ReadEvent]) -> &Listing {
        events
            .iter()
            .find_map(|event| match event {
                ReadEvent::Measured(listing) => Some(listing),
                _ => None,
            })
            .expect("a measured list")
    }

    fn ended(events: &[ReadEvent]) -> ReadEnd {
        match events.last() {
            Some(ReadEvent::Ended(end)) => *end,
            other => panic!("expected the end last, got {other:?}"),
        }
    }

    fn entry<'a>(listing: &'a Listing, name: &[u8]) -> &'a crate::folder_entries::Entry {
        listing
            .chosen
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("no entry {}", String::from_utf8_lossy(name)))
    }

    /// Open handles of this process that point at or below `folder`.
    fn handles_under(folder: &Path) -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter(|found| fs::read_link(found.path()).is_ok_and(|to| to.starts_with(folder)))
            .count()
    }

    #[test]
    fn a_folder_lists_names_kinds_sizes_and_dates_at_once() {
        let setup = setup();
        put(&setup.root.join("big.bin"), 20_000);
        put(&setup.root.join("small.txt"), 10);
        put(&setup.root.join("Sub/inner"), 100);
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(ended(&events), ReadEnd::Done);
        let names: Vec<_> = first
            .chosen
            .entries
            .iter()
            .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
            .collect();
        assert_eq!(names[0], "big.bin");
        let big = entry(first, b"big.bin");
        assert_eq!(big.kind, Kind::File);
        assert!(matches!(big.size, Size::Known { bytes, at_least: false } if bytes >= 20_000));
        assert!(big.changed.is_some());
        assert_eq!(entry(first, b"Sub").kind, Kind::Folder);
        assert_eq!(first.entries, 3);
        assert!(first.chosen.more.is_none());
    }

    #[test]
    fn folders_the_scan_did_not_size_are_measured_after_the_list() {
        let setup = setup();
        put(&setup.root.join("a/one"), 30_000);
        put(&setup.root.join("a/deeper/two"), 30_000);
        put(&setup.root.join("b/three"), 100);
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(entry(first, b"a").size, Size::Measuring);
        assert!(first.measuring && !first.from_scan);
        let after = measured(&events);
        assert!(!after.measuring);
        let Size::Known { bytes: a, at_least } = entry(after, b"a").size else {
            panic!("a should be sized");
        };
        assert!(a >= 60_000 && !at_least);
        let Size::Known { bytes: b, .. } = entry(after, b"b").size else {
            panic!("b should be sized");
        };
        assert!(b < a);
        // Largest first once the sizes are in.
        assert_eq!(after.chosen.entries[0].name, b"a");
        assert_eq!(ended(&events), ReadEnd::Done);
    }

    #[test]
    fn sizes_from_the_scan_are_used_and_nothing_is_measured() {
        let mut setup = setup();
        put(&setup.root.join("a/one"), 100);
        let size = KnownSize {
            bytes: 12_345,
            items: 7,
            at_least: false,
        };
        setup.request.known = Some(HashMap::from([(b"a".to_vec(), size)]));
        let events = read(setup.request);
        assert_eq!(events.len(), 2, "{events:?}");
        let first = listed(&events);
        let a = entry(first, b"a");
        assert_eq!(
            a.size,
            Size::Known {
                bytes: 12_345,
                at_least: false
            }
        );
        assert_eq!(a.items, Some(7));
        assert!(a.from_scan && first.from_scan && !first.measuring);
    }

    #[test]
    fn names_with_newlines_and_bad_utf8_are_kept_byte_for_byte() {
        let setup = setup();
        let odd = [
            OsStr::from_bytes(b"a\nb"),
            OsStr::from_bytes(b"bad\xff\xfe"),
        ];
        for name in odd {
            put(&setup.root.join(name), 10);
        }
        let events = read(setup.request);
        let first = listed(&events);
        for name in odd {
            assert_eq!(entry(first, name.as_bytes()).kind, Kind::File);
        }
    }

    #[test]
    fn a_link_shows_where_it_points_and_is_never_followed() {
        let setup = setup();
        put(&setup.root.join("target/huge"), 100_000);
        symlink(setup.root.join("target"), setup.root.join("shortcut")).unwrap();
        symlink("/does/not/exist", setup.root.join("dangling")).unwrap();
        let events = read(setup.request);
        let first = listed(&events);
        let link = entry(first, b"shortcut");
        assert_eq!(
            link.kind,
            Kind::Link(setup.root.join("target").as_os_str().as_bytes().to_vec())
        );
        assert_eq!(link.size, Size::Unknown);
        assert_eq!(
            entry(first, b"dangling").kind,
            Kind::Link(b"/does/not/exist".to_vec())
        );
    }

    #[test]
    fn a_folder_reached_through_a_link_is_not_read() {
        let mut setup = setup();
        put(&setup.root.join("real/file"), 10);
        symlink(setup.root.join("real"), setup.root.join("via")).unwrap();
        setup.request.folder = setup.root.join("via");
        let events = read(setup.request);
        assert_eq!(events, [ReadEvent::Ended(ReadEnd::NotThere)]);
    }

    #[test]
    fn a_folder_that_is_not_there_while_the_drive_is_says_so() {
        let mut setup = setup();
        setup.request.folder = setup.root.join("gone");
        assert_eq!(read(setup.request), [ReadEvent::Ended(ReadEnd::NotThere)]);
    }

    #[test]
    fn a_folder_the_person_may_not_open_is_locked_and_not_sized() {
        if is_root() {
            return;
        }
        let setup = setup();
        put(&setup.root.join("secret/inside"), 10);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();
        let events = read(setup.request);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o755)).unwrap();
        let secret = entry(listed(&events), b"secret");
        assert_eq!(secret.access, Access::Owner);
        assert_eq!(secret.size, Size::Unknown);
    }

    #[test]
    fn a_folder_that_cannot_be_read_ends_as_cant_read() {
        if is_root() {
            return;
        }
        let mut setup = setup();
        put(&setup.root.join("secret/inside"), 10);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();
        setup.request.folder = setup.root.join("secret");
        let events = read(setup.request);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(events, [ReadEvent::Ended(ReadEnd::CantRead)]);
    }

    #[test]
    fn a_name_that_cannot_be_looked_at_marks_the_list_partial_and_is_never_an_empty_folder() {
        if is_root() {
            return;
        }
        let setup = setup();
        put(&setup.root.join("a"), 10);
        put(&setup.root.join("b"), 10);
        // Names can be listed but not looked at: no search right on the folder.
        fs::set_permissions(&setup.root, fs::Permissions::from_mode(0o400)).unwrap();
        let events = read(setup.request);
        fs::set_permissions(&setup.root, fs::Permissions::from_mode(0o755)).unwrap();
        let first = listed(&events);
        assert!(first.partial);
        assert_eq!(first.entries, 0);
        assert_eq!(ended(&events), ReadEnd::Done);
    }

    #[test]
    fn a_selected_name_in_the_list_or_a_mount_point_here_is_not_looked_at_again() {
        let one = crate::folder_entries::Entry {
            name: b"net".to_vec(),
            kind: Kind::Folder,
            size: Size::Unknown,
            items: None,
            changed: None,
            place: Place::Plain,
            access: Access::Open,
            from_scan: false,
        };
        let mounts: HashSet<Vec<u8>> = HashSet::from([b"mnt".to_vec()]);
        assert!(!needs_a_look(b"net", std::slice::from_ref(&one), &mounts));
        assert!(!needs_a_look(b"mnt", &[], &mounts));
        assert!(needs_a_look(b"gone", std::slice::from_ref(&one), &mounts));
    }

    #[test]
    fn a_complete_read_is_not_partial() {
        let setup = setup();
        put(&setup.root.join("a"), 10);
        let events = read(setup.request);
        assert!(!listed(&events).partial);
    }

    #[test]
    fn a_mount_point_of_another_drive_is_decided_from_the_table_and_never_looked_at() {
        if is_root() {
            return;
        }
        let mut setup = setup();
        put(&setup.root.join("net/x"), 10);
        let other = DriveKey::Source("/dev/sdy1".into());
        let mut net = mount_at(&setup.root.join("net"), "ext4", None);
        net.mount.source = "/dev/sdy1".into();
        setup.request.table.push(net);
        setup
            .request
            .drives
            .push((other.clone(), vec![setup.root.join("net")]));
        // Looking at any name would fail here: the folder can be listed but not searched.
        fs::set_permissions(&setup.root, fs::Permissions::from_mode(0o400)).unwrap();
        let events = read(setup.request);
        fs::set_permissions(&setup.root, fs::Permissions::from_mode(0o755)).unwrap();
        let first = listed(&events);
        assert_eq!(entry(first, b"net").place, Place::AnotherDrive(other));
        assert_eq!(entry(first, b"net").kind, Kind::Folder);
        assert!(!first.partial);
    }

    #[test]
    fn a_folder_the_scan_knew_measures_only_the_folders_it_did_not_know() {
        let folder = |name: &str, size: Size| {
            let mut entry = crate::folder_entries::Entry {
                name: name.as_bytes().to_vec(),
                kind: Kind::Folder,
                size,
                items: None,
                changed: None,
                place: Place::Plain,
                access: Access::Open,
                from_scan: false,
            };
            entry.items = None;
            entry
        };
        let all = vec![
            folder(
                "known",
                Size::Known {
                    bytes: 1,
                    at_least: false,
                },
            ),
            folder("new", Size::Measuring),
            folder("newer", Size::Measuring),
        ];
        assert_eq!(
            measure_plan(true, &all),
            MeasurePlan::Each(vec![b"new".to_vec(), b"newer".to_vec()])
        );
        assert_eq!(measure_plan(false, &all), MeasurePlan::Whole);
        assert_eq!(measure_plan(true, &all[..1]), MeasurePlan::Nothing);
        assert_eq!(measure_plan(false, &[]), MeasurePlan::Nothing);
    }

    #[test]
    fn a_folder_measured_by_itself_leaves_out_what_the_plan_skips_inside_it() {
        let mut setup = setup();
        put(&setup.root.join("known/x"), 10);
        put(&setup.root.join("new/one"), 30_000);
        put(&setup.root.join("new/other/inner"), 30_000);
        setup.request.skips = vec![Skip {
            path: setup.root.join("new/other"),
            same_as: "/somewhere".into(),
        }];
        setup.request.known = Some(HashMap::from([(
            b"known".to_vec(),
            KnownSize {
                bytes: 5,
                items: 1,
                at_least: false,
            },
        )]));
        let events = read(setup.request);
        let after = measured(&events);
        let Size::Known { bytes, .. } = entry(after, b"new").size else {
            panic!("new should be sized");
        };
        assert!((30_000..45_000).contains(&bytes), "{bytes}");
        assert_eq!(
            entry(after, b"known").size,
            Size::Known {
                bytes: 5,
                at_least: false
            }
        );
    }

    #[test]
    fn a_mount_that_is_not_the_listed_one_is_the_drive_gone() {
        let mut setup = setup();
        let wrong = mount_at(&setup.root, "ext4", Some(999_999_999));
        setup.request.table = vec![wrong];
        assert_eq!(read(setup.request), [ReadEvent::Ended(ReadEnd::DriveGone)]);
    }

    #[test]
    fn stop_before_the_start_lists_nothing() {
        let setup = setup();
        put(&setup.root.join("a/one"), 10);
        let events = start_folder_read(
            setup.request,
            Arc::new(AtomicBool::new(true)),
            Box::new(|| {}),
        )
        .finish();
        assert_eq!(events, [ReadEvent::Ended(ReadEnd::Stopped)]);
    }

    #[test]
    fn more_than_the_most_entries_gives_the_largest_and_counts_the_rest() {
        let setup = setup();
        for number in 0..SHOWN_MOST + 500 {
            put(&setup.root.join(format!("f{number:05}")), number % 7);
        }
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(first.entries, SHOWN_MOST + 500);
        assert_eq!(first.chosen.entries.len(), SHOWN_MOST);
        let more = first.chosen.more.unwrap();
        assert_eq!(more.count, 500);
        assert!(more.smaller);
    }

    #[test]
    fn what_is_not_on_a_disk_or_on_another_drive_is_marked_and_not_sized() {
        let mut setup = setup();
        put(&setup.root.join("proc/x"), 10);
        put(&setup.root.join("backup/x"), 10);
        setup
            .request
            .table
            .push(mount_at(&setup.root.join("proc"), "proc", None));
        let other = DriveKey::Source("/dev/sdy1".into());
        let mut backup = mount_at(&setup.root.join("backup"), "ext4", None);
        backup.mount.source = "/dev/sdy1".into();
        setup.request.table.push(backup);
        setup
            .request
            .drives
            .push((other.clone(), vec![setup.root.join("backup")]));
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(entry(first, b"proc").place, Place::NotOnDisk);
        assert_eq!(entry(first, b"proc").size, Size::Unknown);
        assert_eq!(entry(first, b"backup").place, Place::AnotherDrive(other));
        assert_eq!(entry(first, b"backup").size, Size::Unknown);
    }

    #[test]
    fn another_mount_of_this_drive_takes_its_size_from_its_own_scan() {
        let mut setup = setup();
        put(&setup.root.join("data/x"), 10);
        let point = setup.root.join("data");
        setup.request.table.push(mount_at(&point, "ext4", None));
        setup
            .request
            .drives
            .iter_mut()
            .for_each(|(_, points)| points.push(point.clone()));
        setup.request.mount_sizes = vec![(
            point,
            KnownSize {
                bytes: 777,
                items: 3,
                at_least: true,
            },
        )];
        let events = read(setup.request);
        let first = listed(&events);
        let data = entry(first, b"data");
        assert_eq!(data.place, Place::Plain);
        assert_eq!(
            data.size,
            Size::Known {
                bytes: 777,
                at_least: true
            }
        );
        assert!(data.from_scan);
    }

    #[test]
    fn measuring_leaves_out_what_another_mount_counts() {
        let mut setup = setup();
        put(&setup.root.join("a/own"), 4_096);
        put(&setup.root.join("a/twin/big"), 200_000);
        setup.request.skips = vec![Skip {
            path: setup.root.join("a/twin"),
            same_as: "/elsewhere".into(),
        }];
        let events = read(setup.request);
        let Size::Known { bytes, .. } = entry(measured(&events), b"a").size else {
            panic!("a should be sized");
        };
        assert!(bytes < 200_000, "{bytes}");
    }

    #[test]
    fn the_selected_name_that_is_gone_is_reported() {
        let setup = setup();
        put(&setup.root.join("here"), 10);
        *setup.request.pin.lock().unwrap() = Some(b"vanished".to_vec());
        let events = read(setup.request);
        assert!(listed(&events).pinned_gone);
        let setup = self::setup();
        put(&setup.root.join("here"), 10);
        *setup.request.pin.lock().unwrap() = Some(b"here".to_vec());
        assert!(!listed(&read(setup.request)).pinned_gone);
    }

    #[test]
    fn no_handle_stays_open_after_any_ending() {
        let setup = setup();
        put(&setup.root.join("a/one"), 10);
        put(&setup.root.join("b"), 10);
        let root = setup.root.clone();
        let _ = read(setup.request);
        assert_eq!(handles_under(&root), 0);
        let mut again = self::setup();
        again.request.folder = again.root.join("gone");
        let root = again.root.clone();
        let _ = read(again.request);
        assert_eq!(handles_under(&root), 0);
        let _ = MountId::Plain(0);
    }

    #[test]
    fn measuring_never_enters_a_mount_point_the_table_knows() {
        for known in [false, true] {
            let mut setup = setup();
            put(&setup.root.join("a/own"), 4_096);
            put(&setup.root.join("a/deeper/mounted/big"), 200_000);
            let point = setup.root.join("a/deeper/mounted");
            setup
                .request
                .table
                .push(mount_at(&point, "ext4", Some(4242)));
            // With a known scan of the folder, each unknown folder is measured by itself.
            setup.request.known = known.then(HashMap::new);
            let events = read(setup.request);
            let Size::Known { bytes, .. } = entry(measured(&events), b"a").size else {
                panic!("a should be sized");
            };
            assert!(bytes < 200_000, "{known} {bytes}");
        }
    }
}
