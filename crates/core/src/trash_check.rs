//! The full check of Move to Trash (WBS 9.6, decision 0023), run when the button is pressed: the quick rules, the
//! drive, a comparison with what the list showed, whether a Trash can be used, and one walk over everything inside, by
//! open handles, with no link followed and no mount crossed. Nothing is written.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::block_device::DevNumber;
use crate::delete::Stamp;
use crate::drive_check::Machine;
use crate::mountinfo::MountDetails;
use crate::trash::ItemKind;
use crate::trash_refusal::{Refusal, Why};
use crate::trash_task::Task;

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
fn judge(_found: &Look, _expect: &Expect) -> Result<(), Why> {
    Err(Why::NotYours)
}

/// Starts the check on a thread of its own.
pub fn start_check(request: CheckRequest) -> Task<Checking> {
    Task::start("trash-check", move |stop, beat| {
        check_watched(&request, stop, beat, &mut |_| {})
    })
}

/// The check, with a call before each entry inside the item is looked at, so that a test can change something then.
fn check_watched(
    _request: &CheckRequest,
    _stop: &AtomicBool,
    _beat: &AtomicU64,
    _looked: &mut dyn FnMut(&Path),
) -> Checking {
    Checking::Stopped
}

#[cfg(test)]
pub(crate) mod tests;
