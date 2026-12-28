//! Why an item is not moved to the Trash (WBS 9.6, decision 0023). One list for the quick rules, the full check and
//! the move, so that the screen has one place to take its words from.

use std::io;
use std::path::PathBuf;

use crate::trash::BadTrash;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Not an absolute path of plain names.
    BadPath,
    /// `/`.
    Root,
    Home,
    HoldsHome,
    /// A name in the path starts with `.`.
    Hidden,
    /// Documents, Downloads and the other main folders.
    MainFolder,
    HoldsMainFolder,
    MountPoint,
    HoldsMount,
    /// A Trash, something in one, or a folder holding one.
    Trash,
    /// On the system disk, only what is inside the home folder.
    OutsideHome,
    /// A network, FUSE, in-memory or unknown file system.
    NotALocalDrive,
    /// `$RECYCLE.BIN` or `System Volume Information`.
    WindowsSystem,
    /// The drive has `Windows/System32` at its top.
    WindowsDrive,
    /// `user-dirs.dirs` or a main folder cannot be read or leads where nothing is looked at, so it cannot be told what
    /// is protected.
    UnknownMainFolders,
    NotYours,
    OthersCanWrite,
    Unreadable,
    /// Deeper than Clean up can empty.
    TooDeep,
    /// A folder its owner cannot write to or enter: Clean up could not empty it.
    OwnerCannotWrite,
    /// The folder the item is in cannot be written to, so nothing can be moved out of it.
    ParentNotWritable,
    /// Another device below it (a btrfs subvolume).
    OtherDevice,
    /// The Trash is on another device than the folder the item is in, so the item cannot be renamed into it.
    TrashOnOtherDevice,
    ReadOnly,
    /// A Trash is there and fails its checks.
    BadTrash(BadTrash),
    /// There is no Trash and none can be made.
    NoTrash,
    /// The system refused.
    Failed(io::ErrorKind),
}

/// One refusal, and what it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub why: Why,
    pub path: PathBuf,
}
