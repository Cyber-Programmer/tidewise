//! The disk scanner for Storage (decision 0023, threat T-38). It measures one mount from a folder that is already
//! open: the app uses it now, the root helper will later (WBS 9.7), so there are no UI types, no printing, no logging
//! of names and no panics (no indexing, no `unwrap` outside the tests, sums saturate).
//!
//! How it stays safe:
//! - After the start it never uses a path again. Every folder is opened relative to the open folder that holds it
//!   (`openat2`, no link followed, no mount crossed) and checked to be the folder that was looked at.
//! - A link is counted as itself and never followed.
//! - It stays on the **mount ID**, not on `st_dev` (btrfs gives each subvolume its own `st_dev`). The unique ID is
//!   preferred; the plain one is the fallback.
//! - It counts every owner's files: it asks no question about owners.
//!
//! What the numbers mean:
//! - **`bytes`** is the space taken on disk (`blocks × 512`) and **includes the folder itself**.
//! - **`items`** counts every entry below the folder (files, links, folders, each name of a file with several names)
//!   and **not the folder itself**.
//! - A file with several names is sized at **the first name reached**. Later names count as items with no bytes. So
//!   measuring one folder again later can give a **larger** size than the whole scan gave that folder.
//! - Watched folders may lie inside each other: each total includes the inner one.
//! - A skipped folder wins over a watched one: it is never entered, so its watched result says "never reached".
#![forbid(unsafe_code)]

use std::os::fd::BorrowedFd;
use std::sync::atomic::{AtomicBool, AtomicU64};

use rustix::io::Errno;

pub use kind::{FileKind, kind_of};
pub use largest::{Age, BigFile, Group, Largest, LargestAsk, MOST_PER_LIST, merge_largest};

mod kind;
mod largest;
mod walker;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

/// How many levels below the start are kept, one folder entry each (decision 0023, item 5).
pub const KEPT_LEVELS: usize = 3;

/// Space and entries. See the module notes for exactly what is counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    /// Space on disk, the folder itself included.
    pub bytes: u64,
    /// Everything below the folder, not the folder itself.
    pub items: u64,
}

/// How completely a folder was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Everything inside was looked at.
    Full,
    /// A lower bound: something inside was unreadable or failed, a limit cut it, or the scan was stopped.
    Partial,
    /// Only for a watched folder: the scan never got to it (not on this mount, skipped, or not found).
    NeverReached,
}

/// A kept folder: the start (index 0) and its folders down to level [`KEPT_LEVELS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Its name in the folder above, as the bytes the file system gave (empty for the start).
    pub name: Vec<u8>,
    /// Index in [`Scan::folders`] of the folder above; `None` for the start.
    pub parent: Option<usize>,
    /// 0 for the start.
    pub level: usize,
    pub size: Size,
    /// `Full` or `Partial`.
    pub coverage: Coverage,
}

/// The result for a folder the caller asked for by handle, at any depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watched {
    pub size: Size,
    pub coverage: Coverage,
}

/// Which mount ID the kernel gave. The unique one is never reused after an unmount; the plain one can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountId {
    Unique(u64),
    Plain(u64),
}

/// A limit that cut the scan or its list of kept folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// Folders deeper than `Limits::depth` were not entered.
    Depth,
    /// The walk stopped after `Limits::entries` entries.
    Entries,
    /// Folders past `Limits::kept_folders` were not kept (their sizes still count in the folders above).
    KeptFolders,
}

/// How a scan ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Whole,
    Stopped,
    /// A limit ended it: the entry limit if it cut the walk, otherwise the first of the others that was reached.
    Limit(Limit),
}

/// Why a folder is in the unreadable list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// `EACCES` or `EPERM`.
    Permission,
    /// `EIO`.
    Io,
    /// Any other error.
    Other,
}

/// A folder that could not be opened or listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    /// From the start, names joined by `/`, as bytes (empty: the start itself).
    pub path: Vec<u8>,
    pub why: Why,
}

/// What a scan found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// The mount ID kind that was used.
    pub mount_id: MountId,
    /// Kept folders; index 0 is the start.
    pub folders: Vec<Folder>,
    /// One per folder in `Ask::watch`, in the caller's order.
    pub watched: Vec<Watched>,
    /// Everything counted, added up as it was found. After any ending it equals the start folder's size.
    pub counted: Size,
    /// Directory entries looked at (the limit counts these).
    pub looked: u64,
    pub ended: Ended,
    /// Entries on another mount: not entered, not sized.
    pub other_mounts: u64,
    /// Folders that matched `Ask::skip`: not entered, not sized.
    pub skipped: u64,
    /// A folder that was swapped for a link, a file or another folder between looking and opening: not entered.
    pub changed: u64,
    /// `ENOENT` on a folder that had been listed. Folders come and go on a running system, so this does not make the
    /// scan incomplete; the caller checks the mount and the device again (decision 0023, item 7).
    pub vanished_folders: u64,
    /// `ENOENT` on a file that had been listed. A pulled USB stick can give only these.
    pub vanished_files: u64,
    /// `EIO`, every time it was seen.
    pub io_errors: u64,
    /// Anything that is not `EACCES`, `EPERM`, `EIO` or `ENOENT` (for example `EMFILE`, or an error while listing).
    pub other_errors: u64,
    /// Folders that could not be opened or listed, for whatever reason except `ENOENT`. A reason counter above can
    /// count the same event too.
    pub unreadable: u64,
    /// The first `Limits::unreadable_paths` of them.
    pub unreadable_list: Vec<Unreadable>,
    /// The largest files, when `Ask::largest` asked for them.
    pub largest: Largest,
}

impl Scan {
    /// The whole mount was looked at and nothing failed unexpectedly. Unreadable folders are expected, and so are
    /// vanished ones, so neither counts against this.
    pub fn complete(&self) -> bool {
        self.ended == Ended::Whole && self.io_errors == 0 && self.other_errors == 0
    }
}

/// Why a scan did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The kernel gave neither the unique nor the plain mount ID, so the mount cannot be told apart.
    NoMountId,
    NotAFolder,
    /// The start could not be looked at or listed.
    Unreadable(std::io::ErrorKind),
}

/// The limits. The defaults are decision 0023's suggestions, not measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Levels below the start that are entered.
    pub depth: usize,
    /// Directory entries looked at.
    pub entries: u64,
    /// Kept folders, the start included.
    pub kept_folders: usize,
    /// Paths kept in `Scan::unreadable_list` (the count is not capped).
    pub unreadable_paths: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            depth: 256,
            entries: 20_000_000,
            kept_folders: 100_000,
            unreadable_paths: 10_000,
        }
    }
}

/// What the caller asks for besides the scan itself.
pub struct Ask<'a> {
    /// Folders whose totals the caller needs, at any depth, matched by identity (device and inode), not by text.
    pub watch: Vec<BorrowedFd<'a>>,
    /// Folders to leave out, matched the same way. They win over `watch`. The start itself is never skipped.
    pub skip: Vec<BorrowedFd<'a>>,
    /// Mount points below the start, as paths relative to it (names joined by `/`, as bytes), from the mount table.
    /// An entry with such a path is counted in [`Scan::other_mounts`] **without being looked at or opened**: a dead
    /// network or FUSE mount would block the look for ever. Give only mounts that can be reached: a covered one would
    /// hide an ordinary folder. A path with a `..` part is ignored.
    pub mount_points: Vec<Vec<u8>>,
    /// A sign of life: one is added before every step of the walk (each entry, each listing, each finished folder),
    /// so before any call that can block. A caller that sees it stand still knows the drive is not answering.
    pub beat: Option<&'a AtomicU64>,
    pub limits: Limits,
    /// Levels below the start that are kept as folder entries (at most [`KEPT_LEVELS`] is the usual). A folder read
    /// from the browsing screen asks for 1: it needs only the sizes of the folders directly inside it.
    pub keep_levels: usize,
    /// A call to `progress` after this many entries looked at (0 is read as 1).
    pub progress_every: u64,
    /// Ask for the unique mount ID and fall back to the plain one. `false` asks for the plain one only, which is what
    /// a kernel older than 6.8 gives (used by the tests of the fallback).
    pub prefer_unique: bool,
    /// Keep the largest files (WBS 9.5). `None` keeps none. The last change (`MTIME`) is asked for in the same `statx`
    /// call either way: it costs no extra call, and nothing is kept of it when this is `None`.
    pub largest: Option<LargestAsk<'a>>,
}

impl Default for Ask<'_> {
    fn default() -> Self {
        Self {
            watch: Vec::new(),
            skip: Vec::new(),
            mount_points: Vec::new(),
            beat: None,
            limits: Limits::default(),
            keep_levels: KEPT_LEVELS,
            progress_every: 16_384,
            prefer_unique: true,
            largest: None,
        }
    }
}

/// What the caller sees while a scan runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Directory entries looked at so far.
    pub entries: u64,
    /// Bytes counted so far.
    pub bytes: u64,
}

/// A point in the walk where the tests may step in (never used outside them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moment {
    /// An entry has been listed and is about to be looked at.
    Listed,
    /// A folder has been looked at and is about to be opened.
    Opening,
}

/// `STATX_MNT_ID` (Linux 5.8) and `STATX_MNT_ID_UNIQUE` (Linux 6.8, `man 2 statx`). rustix names only the first.
pub(crate) const STATX_MNT_ID: u32 = 0x1000;
pub(crate) const STATX_MNT_ID_UNIQUE: u32 = 0x4000;

/// The mount ID in a `statx` answer: the unique one when the kernel says it gave that, else the plain one, else none.
pub(crate) fn mount_id(mask: u32, value: u64) -> Option<MountId> {
    if mask & STATX_MNT_ID_UNIQUE != 0 {
        Some(MountId::Unique(value))
    } else if mask & STATX_MNT_ID != 0 {
        Some(MountId::Plain(value))
    } else {
        None
    }
}

/// The mount ID of the start, or the reason to refuse: with neither kind the mount cannot be told apart.
pub(crate) fn root_id(mask: u32, value: u64) -> Result<MountId, Refused> {
    mount_id(mask, value).ok_or(Refused::NoMountId)
}

/// What an error from the file system means for the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cause {
    /// `EACCES`, `EPERM`: expected.
    Permission,
    /// `EIO`: the device may be failing or gone.
    Io,
    /// `ENOENT` on something that was listed: it is gone.
    Gone,
    /// Anything else (`EMFILE`, `ENOMEM`, `ESTALE`, ...): unexpected.
    Other,
}

pub(crate) fn cause(error: Errno) -> Cause {
    match error {
        Errno::ACCESS | Errno::PERM => Cause::Permission,
        Errno::IO => Cause::Io,
        Errno::NOENT => Cause::Gone,
        _ => Cause::Other,
    }
}

/// Measures the mount that holds `start`, from `start` down. `stop` is checked at every entry. `progress` is called
/// every `ask.progress_every` entries. Measuring one folder again, when it is opened, is the same call with that
/// folder's handle.
pub fn scan(
    start: BorrowedFd<'_>,
    ask: &Ask<'_>,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<Scan, Refused> {
    scan_with(start, ask, stop, progress, &mut |_, _| None)
}

/// `scan`, with a call at each [`Moment`] that may pretend the next system call failed with an error, or change the
/// tree. Only the tests pass anything but "do nothing".
pub(crate) fn scan_with(
    start: BorrowedFd<'_>,
    ask: &Ask<'_>,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    hook: &mut dyn FnMut(Moment, &[u8]) -> Option<Errno>,
) -> Result<Scan, Refused> {
    walker::run(start, ask, stop, progress, hook)
}
