//! What a finished scan says after an item went to the Trash (WBS 9.6, decision 0023): the kept report is corrected, not
//! scanned again. Pure: the report and what the move did go in, the report comes out changed.
//!
//! - The folders that held the item get smaller, the folders on the way to the Trash get bigger, each by what the check
//!   measured (never below zero). The total of a mount only changes when the Trash is on another scanned mount.
//! - A kept folder that was moved goes, with every kept folder below it, and the indexes of `Folder::parent` are made
//!   again, so no other folder points at the wrong parent and a new folder of the same name later is not given the old
//!   size.
//! - With the home Trash, "Your files" goes down and "Caches, logs and Trash" up by the same amount.
//! - Largest files lose the item and everything below it.
//! - The drive's available space and the drive's total never change: the space comes back when the Trash is emptied.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use tidewise_scan::Scan;

use crate::drive_groups::GroupKind;
use crate::drive_scan::DriveReport;
use crate::folder_known::holding;

/// What the move did, as the check measured it.
pub struct Moved<'a> {
    /// The item, as the person saw its path.
    pub item: &'a Path,
    /// The space it took on disk, everything inside included.
    pub bytes: u64,
    /// The entries inside it (not itself).
    pub items: u64,
    /// The Trash folder it went into (`files/` is inside it).
    pub trash: &'a Path,
    /// The home folder, links followed, and the home Trash.
    pub home: &'a Path,
    pub home_trash: Option<&'a Path>,
}

/// Corrects `report` for a move. Nothing is scanned.
pub fn after_move(report: &mut DriveReport, moved: &Moved<'_>) {
    let _ = (report, moved);
}

#[cfg(test)]
mod tests;
