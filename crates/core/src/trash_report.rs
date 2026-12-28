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

use tidewise_scan::{Scan, Size};

use crate::drive_groups::GroupKind;
use crate::drive_scan::DriveReport;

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
    /// The home folder, links followed, and the home Trash. Without a home, no group moves.
    pub home: Option<&'a Path>,
    pub home_trash: Option<&'a Path>,
}

/// Corrects `report` for a move. Nothing is scanned.
pub fn after_move(report: &mut DriveReport, moved: &Moved<'_>) {
    let size = Size {
        bytes: moved.bytes,
        // The item itself is one entry of the folder it was in.
        items: moved.items.saturating_add(1),
    };
    // What left: the folders it was in, or the item itself when it is a kept folder.
    if let Some(at) = holding(report, moved.item)
        && let Some(mount) = report.mounts.get_mut(at)
    {
        let point = mount.mount.mount.point.clone();
        if let Ok(scan) = mount.scan.as_mut()
            && let Ok(inside) = moved.item.strip_prefix(&point)
        {
            leave(scan, inside, size);
        }
    }
    // What arrived: `files/` in the Trash and the folders above it.
    let files = moved.trash.join("files");
    if let Some(at) = holding(report, &files)
        && let Some(mount) = report.mounts.get_mut(at)
    {
        let point = mount.mount.mount.point.clone();
        if let Ok(scan) = mount.scan.as_mut()
            && let Ok(inside) = files.strip_prefix(&point)
        {
            arrive(scan, inside, size);
        }
    }
    // The home Trash: the same amount moves between two groups.
    if moved.home_trash == Some(moved.trash)
        && moved.home.is_some_and(|home| moved.item.starts_with(home))
    {
        shift_groups(report, moved.bytes);
    }
    // Largest files.
    let item = moved.item.as_os_str().as_bytes();
    report.largest.files.retain(|file| {
        let path = file.path.as_slice();
        !(path == item || (path.starts_with(item) && path.get(item.len()) == Some(&b'/')))
    });
}

/// The index of the mount that holds `path`: the deepest whose point is a prefix. If its scan did not run, nothing is
/// corrected: a mount further out does not hold what is on it.
fn holding(report: &DriveReport, path: &Path) -> Option<usize> {
    report
        .mounts
        .iter()
        .enumerate()
        .filter(|(_, found)| path.starts_with(&found.mount.mount.point))
        .max_by_key(|(_, found)| found.mount.mount.point.as_os_str().len())
        .filter(|(_, found)| found.scan.is_ok())
        .map(|(index, _)| index)
}

/// The kept folders on the way down `inside`, from the top, as far as they are kept.
fn way(scan: &Scan, inside: &Path) -> Vec<usize> {
    let mut at = 0;
    let mut found = Vec::new();
    if scan.folders.is_empty() {
        return found;
    }
    found.push(at);
    for part in inside.components() {
        let name = part.as_os_str().as_bytes();
        let Some(next) = scan
            .folders
            .iter()
            .position(|folder| folder.parent == Some(at) && folder.name == name)
        else {
            break;
        };
        at = next;
        found.push(at);
    }
    found
}

fn smaller(size: &mut Size, by: Size) {
    size.bytes = size.bytes.saturating_sub(by.bytes);
    size.items = size.items.saturating_sub(by.items);
}

fn bigger(size: &mut Size, by: Size) {
    size.bytes = size.bytes.saturating_add(by.bytes);
    size.items = size.items.saturating_add(by.items);
}

/// The item left `inside`: the folders above it shrink, and if it is a kept folder it goes with everything kept below.
fn leave(scan: &mut Scan, inside: &Path, by: Size) {
    let depth = inside.components().count();
    let found = way(scan, inside);
    // Everything on the way but the item itself holds it.
    let above = if found.len() > depth {
        found.len().saturating_sub(1)
    } else {
        found.len()
    };
    for at in found.iter().take(above) {
        if let Some(folder) = scan.folders.get_mut(*at) {
            smaller(&mut folder.size, by);
        }
    }
    // The top counts everything the mount holds.
    if !found.is_empty() {
        smaller(&mut scan.counted, by);
    }
    if found.len() > depth
        && let Some(gone) = found.last()
    {
        remove_folder(scan, *gone);
    }
}

/// An item arrived in `inside`: every kept folder on the way grows.
fn arrive(scan: &mut Scan, inside: &Path, by: Size) {
    let found = way(scan, inside);
    for at in &found {
        if let Some(folder) = scan.folders.get_mut(*at) {
            bigger(&mut folder.size, by);
        }
    }
    if !found.is_empty() {
        bigger(&mut scan.counted, by);
    }
}

/// Takes a kept folder out with every kept folder below it, and makes the parent indexes again.
fn remove_folder(scan: &mut Scan, gone: usize) {
    let mut doomed = vec![false; scan.folders.len()];
    if let Some(mark) = doomed.get_mut(gone) {
        *mark = true;
    }
    // A parent may stand after its child in the list, so go on until nothing more is marked.
    loop {
        let mut more = false;
        for (index, folder) in scan.folders.iter().enumerate() {
            let held = folder
                .parent
                .is_some_and(|parent| doomed.get(parent) == Some(&true));
            if held && doomed.get(index) == Some(&false) {
                if let Some(mark) = doomed.get_mut(index) {
                    *mark = true;
                }
                more = true;
            }
        }
        if !more {
            break;
        }
    }
    let mut new_index = Vec::with_capacity(scan.folders.len());
    let mut kept = 0_usize;
    for mark in &doomed {
        new_index.push(if *mark { None } else { Some(kept) });
        kept += usize::from(!*mark);
    }
    let old = std::mem::take(&mut scan.folders);
    scan.folders = old
        .into_iter()
        .zip(doomed)
        .filter(|(_, mark)| !*mark)
        .map(|(mut folder, _)| {
            folder.parent = folder
                .parent
                .and_then(|parent| new_index.get(parent).copied().flatten());
            folder
        })
        .collect();
}

/// "Your files" down, "Caches, logs and Trash" up, by what "Your files" could give.
fn shift_groups(report: &mut DriveReport, bytes: u64) {
    let groups = &mut report.groups.groups;
    let has_caches = groups.iter().any(|g| g.kind == GroupKind::CachesLogsTrash);
    let Some(yours) = groups.iter_mut().find(|g| g.kind == GroupKind::YourFiles) else {
        return;
    };
    if !has_caches {
        return;
    }
    let moved = bytes.min(yours.bytes);
    yours.bytes -= moved;
    if let Some(caches) = groups
        .iter_mut()
        .find(|g| g.kind == GroupKind::CachesLogsTrash)
    {
        caches.bytes = caches.bytes.saturating_add(moved);
    }
}

#[cfg(test)]
mod tests;
