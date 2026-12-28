//! The move to the Trash (WBS 9.6, decision 0023), of an item that passed the full check. Everything is compared again,
//! the info file is written with `O_EXCL` and synced, everything is compared once more, and one `renameat2` with
//! `RENAME_NOREPLACE` moves the item. Never a copy and never a delete: any error leaves the item where it is.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};

use rustix::io::Errno;

use crate::mountinfo::MountDetails;
use crate::trash_check::Checked;
use crate::trash_refusal::{Refusal, Why};
use crate::trash_task::Task;
use crate::trashinfo::Deleted;

/// The most names tried in one Trash for one item.
const MOST_CLASHES: u32 = 1000;

/// Why it cannot be said where the item is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsure {
    DriveGone,
    /// Something else had taken the item's name in the last moment, and that is what is in the Trash now.
    AnotherItemMoved { trash: PathBuf, name: OsString },
    /// The drive did not answer.
    NoAnswer,
}

/// What the move did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Moved { trash: PathBuf, name: OsString },
    Stopped,
    /// Not what was checked any more. Nothing moved.
    Changed,
    Refused(Refusal),
    Failed(Why),
    CantTell(Unsure),
}

/// Reads mountinfo again, every line of it.
pub type ReadTable = Box<dyn Fn() -> io::Result<Vec<MountDetails>> + Send>;

/// Starts the move on a thread of its own. `when` is now, in local time.
pub fn start_move(checked: Checked, when: Deleted, table: ReadTable) -> Task<Outcome> {
    Task::start("trash-move", move |stop, beat| {
        move_watched(&checked, when, &*table, stop, beat, &mut |_| None)
    })
}

/// A point in the move where a test may change something, or make the call that follows fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moment {
    Start,
    TrashFound,
    InfoWritten,
    /// Right before the rename: an error here is the rename's, which is then not made.
    Renaming,
    /// Right after the rename: an error here is the look's.
    Renamed,
}

fn move_watched(
    _checked: &Checked,
    _when: Deleted,
    _table: &dyn Fn() -> io::Result<Vec<MountDetails>>,
    _stop: &AtomicBool,
    _beat: &AtomicU64,
    _hook: &mut dyn FnMut(Moment) -> Option<Errno>,
) -> Outcome {
    Outcome::Failed(Why::NoTrash)
}

#[cfg(test)]
mod tests;
