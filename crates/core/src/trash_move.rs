//! The move to the Trash (WBS 9.6, decision 0023), of an item that passed the full check. Everything is compared again,
//! the info file is written with `O_EXCL` and synced, everything is compared once more, and one `renameat2` with
//! `RENAME_NOREPLACE` moves the item. Never a copy and never a delete: any error leaves the item where it is.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, fstat, fsync, openat, renameat_with};
use rustix::io::Errno;

use crate::delete::{Stamp, is_plain_name, unlink_entry};
use crate::drive_check::{device_present, is_the_listed_mount};
use crate::mountinfo::MountDetails;
use crate::trash::BadTrash;
use crate::trash_check::{Checked, drives_in_use, open_below, real_home_trash, same_drive};
use crate::trash_place::{Ground, TrashDir, failed, find_trash};
use crate::trash_refusal::{Refusal, Why};
use crate::trash_rules::{Around, mount_of};
use crate::trash_task::Task;
use crate::trashinfo::{Deleted, trash_name, write_trashinfo};

/// The most names tried in one Trash for one item.
const MOST_CLASHES: u32 = 1000;

/// Why it cannot be said where the item is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsure {
    DriveGone,
    /// Something else had taken the item's name in the last moment, and that is what is in the Trash now.
    AnotherItemMoved {
        trash: PathBuf,
        name: OsString,
    },
    /// A look for the item failed, so where it is was not seen.
    NoAnswer,
    /// The drive answered, and the item is neither where it was nor in the Trash.
    InNeitherPlace,
}

/// What the move did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Moved {
        trash: PathBuf,
        name: OsString,
    },
    Stopped,
    /// The drive went before anything was tried: nothing was moved.
    DriveGone,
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

/// [`start_move`] when the time is read on the move's own thread (`when` runs there): the screen reads no clock that may
/// have to read a file for its time zone.
pub fn start_move_with(
    checked: Checked,
    when: Box<dyn FnOnce() -> Deleted + Send>,
    table: ReadTable,
) -> Task<Outcome> {
    Task::start("trash-move", move |stop, beat| {
        let when = when();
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
    checked: &Checked,
    when: Deleted,
    table: &dyn Fn() -> io::Result<Vec<MountDetails>>,
    stop: &AtomicBool,
    beat: &AtomicU64,
    hook: &mut dyn FnMut(Moment) -> Option<Errno>,
) -> Outcome {
    let mut mover = Move {
        checked,
        table,
        stop,
        beat,
        hook,
    };
    match mover.run(when) {
        Ok(outcome) | Err(outcome) => outcome,
    }
}

/// The open folders of one comparison.
struct Compared {
    top: OwnedFd,
    parent: OwnedFd,
    table: Vec<MountDetails>,
}

struct Move<'a> {
    checked: &'a Checked,
    table: &'a dyn Fn() -> io::Result<Vec<MountDetails>>,
    stop: &'a AtomicBool,
    beat: &'a AtomicU64,
    hook: &'a mut dyn FnMut(Moment) -> Option<Errno>,
}

impl Move<'_> {
    /// An `Err` is the outcome of a move that ended before the rename; nothing was moved then.
    fn run(&mut self, when: Deleted) -> Result<Outcome, Outcome> {
        (self.hook)(Moment::Start);
        let compared = self.compare().map_err(|end| self.nothing_moved(end))?;
        let trash = self
            .trash(&compared)
            .map_err(|end| self.nothing_moved(end))?;
        (self.hook)(Moment::TrashFound);

        let item = self.checked.item.as_path();
        let kept = match &trash.top {
            None => item,
            Some(top) => item.strip_prefix(top).map_err(|_| Outcome::Changed)?,
        };
        let text = write_trashinfo(kept, when);
        for number in 1..=MOST_CLASHES {
            self.step()?;
            let name = trash_name(&self.checked.name, number);
            let mut info_name = name.clone();
            info_name.push(".trashinfo");
            let info = match openat(
                &trash.info,
                &info_name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(info) => info,
                Err(Errno::EXIST) => continue,
                Err(error) => return Err(self.nothing_moved(Outcome::Failed(failed(error)))),
            };
            // From here on the info file is ours, and is removed wherever the item stays.
            let mut info = File::from(info);
            self.beat.fetch_add(1, Ordering::Relaxed);
            // No test guards `sync_all`: only a power cut would show that it is gone.
            let written = info.write_all(&text).and_then(|()| info.sync_all());
            drop(info);
            if let Err(error) = written {
                take_back(&trash, &info_name);
                return Err(self.nothing_moved(Outcome::Failed(Why::Failed(error.kind()))));
            }
            // The new name in info/ too, so that a power cut does not leave the item in files/ with no origin. Best effort:
            // some file systems cannot sync a folder, and the move is no worse for it.
            let _ = fsync(&trash.info);
            (self.hook)(Moment::InfoWritten);
            // The sync can take seconds on a slow stick, so everything is compared again, directly before the rename.
            let again = match self.compare() {
                Ok(again) => again,
                Err(end) => {
                    take_back(&trash, &info_name);
                    return Err(self.nothing_moved(end));
                }
            };
            let renamed = match (self.hook)(Moment::Renaming) {
                Some(error) => Err(error),
                None => rename_into_trash(
                    again.parent.as_fd(),
                    &self.checked.name,
                    trash.files.as_fd(),
                    &name,
                ),
            };
            match renamed {
                Ok(()) => return Ok(self.look(&trash, name)),
                Err(Errno::EXIST) => take_back(&trash, &info_name),
                Err(error) => {
                    let from = again.parent.as_fd();
                    return Ok(self.after_error(&trash, &info_name, from, name, error));
                }
            }
        }
        Err(Outcome::Failed(Why::Failed(io::ErrorKind::AlreadyExists)))
    }

    fn step(&self) -> Result<(), Outcome> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(Outcome::Stopped);
        }
        self.beat.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn drive_there(&self) -> bool {
        let checked = self.checked;
        let machine = &*checked.machine;
        device_present(machine, &checked.mount, checked.device, &checked.disks)
            && is_the_listed_mount(machine, &checked.mount)
    }

    /// What ends a move before the rename was tried: if the drive went, that is what to say.
    fn nothing_moved(&self, end: Outcome) -> Outcome {
        if end == Outcome::Stopped || self.drive_there() {
            end
        } else {
            Outcome::DriveGone
        }
    }

    fn why_unsure(&self) -> Unsure {
        if self.drive_there() {
            Unsure::NoAnswer
        } else {
            Unsure::DriveGone
        }
    }

    /// The drive, the mount table, the parent folder and the item, as they were at the check.
    fn compare(&self) -> Result<Compared, Outcome> {
        let checked = self.checked;
        self.step()?;
        if !self.drive_there() {
            return Err(Outcome::DriveGone);
        }
        self.step()?;
        let table = (self.table)().map_err(|error| Outcome::Failed(Why::Failed(error.kind())))?;
        let mount = mount_of(
            &checked.item,
            &Around {
                home: &checked.home,
                main_folders: &checked.main_folders,
                home_trash: checked.home_trash.as_deref(),
                table: &table,
            },
        )
        .map_err(|why| {
            Outcome::Refused(Refusal {
                why,
                path: checked.item.clone(),
            })
        })?;
        if mount != checked.mount {
            return Err(Outcome::Changed);
        }
        // Whatever cannot be opened or looked at now is not what was checked.
        let changed = |_: Errno| Outcome::Changed;
        self.step()?;
        let top = checked
            .machine
            .open_folder(&mount.mount.point)
            .map_err(|_| changed(Errno::IO))?;
        let inside = checked
            .item
            .parent()
            .and_then(|parent| parent.strip_prefix(&mount.mount.point).ok())
            .ok_or(Outcome::Changed)?;
        let parent = open_below(&top, inside).map_err(changed)?;
        // Device and inode only: the folder's times change when anything else arrives in it.
        let found = fstat(&parent).map_err(changed)?;
        if (found.st_dev, found.st_ino) != checked.parent {
            return Err(Outcome::Changed);
        }
        self.step()?;
        let now = Stamp::of(parent.as_fd(), Path::new(&checked.name)).map_err(changed)?;
        if now != checked.stamp {
            return Err(Outcome::Changed);
        }
        Ok(Compared { top, parent, table })
    }

    /// The Trash, made now where it is missing.
    fn trash(&self, compared: &Compared) -> Result<TrashDir, Outcome> {
        let checked = self.checked;
        self.step()?;
        let used = drives_in_use(
            &compared.table,
            [Path::new("/"), &checked.home, &checked.item],
        );
        let may_touch = |mount: &MountDetails| used.iter().any(|one| same_drive(one, mount));
        let home_trash =
            real_home_trash(&compared.table, checked.home_trash.as_deref(), &may_touch).map_err(
                |()| {
                    Outcome::Refused(Refusal {
                        why: Why::BadTrash(BadTrash::Unreadable),
                        path: checked.home_trash.clone().unwrap_or_default(),
                    })
                },
            )?;
        let found = find_trash(
            &Ground {
                top: &compared.top,
                point: &checked.mount.mount.point,
                mount_id: checked.mount.id,
                home_trash,
                uid: checked.uid,
            },
            true,
        )
        .map_err(Outcome::Refused)?;
        found.open().ok_or_else(|| {
            Outcome::Refused(Refusal {
                why: Why::NoTrash,
                path: checked.mount.mount.point.clone(),
            })
        })
    }

    /// Whether `name` in `holder` is the checked item, by device and inode: a rename changes the change time. An
    /// error: the look itself failed.
    fn holds_item(&self, holder: BorrowedFd<'_>, name: &OsStr) -> Result<bool, Errno> {
        match Stamp::of(holder, Path::new(name)) {
            Ok(found) => {
                let checked = &self.checked.stamp;
                Ok((found.device, found.inode) == (checked.device, checked.inode))
            }
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The rename said it failed: where the item is now decides what happened. The info goes only when the item is
    /// known not to be in the Trash.
    fn after_error(
        &self,
        trash: &TrashDir,
        info_name: &OsStr,
        from: BorrowedFd<'_>,
        name: OsString,
        error: Errno,
    ) -> Outcome {
        if !self.drive_there() {
            return Outcome::CantTell(Unsure::DriveGone);
        }
        let in_its_place = self.holds_item(from, &self.checked.name);
        if in_its_place == Ok(true) {
            take_back(trash, info_name);
            return Outcome::Failed(failed(error));
        }
        match self.holds_item(trash.files.as_fd(), &name) {
            Ok(true) => Outcome::Moved {
                trash: trash.path.clone(),
                name,
            },
            Ok(false) if in_its_place.is_ok() && error == Errno::NOENT => {
                take_back(trash, info_name);
                Outcome::Changed
            }
            Ok(false) if in_its_place.is_ok() => Outcome::CantTell(Unsure::InNeitherPlace),
            _ => Outcome::CantTell(Unsure::NoAnswer),
        }
    }

    /// What is in the Trash after the rename said it moved.
    fn look(&mut self, trash: &TrashDir, name: OsString) -> Outcome {
        self.beat.fetch_add(1, Ordering::Relaxed);
        let found = match (self.hook)(Moment::Renamed) {
            Some(error) => Err(error),
            None => Stamp::of(trash.files.as_fd(), Path::new(&name)),
        };
        let trash = trash.path.clone();
        match found {
            Ok(found)
                if (found.device, found.inode)
                    == (self.checked.stamp.device, self.checked.stamp.inode) =>
            {
                Outcome::Moved { trash, name }
            }
            Ok(_) => Outcome::CantTell(Unsure::AnotherItemMoved { trash, name }),
            Err(_) => Outcome::CantTell(self.why_unsure()),
        }
    }
}

/// Removes the info file that this move made. If even that fails, Clean up removes it after a day (decision 0022).
fn take_back(trash: &TrashDir, info_name: &OsStr) {
    let _ = unlink_entry(trash.info.as_fd(), info_name, AtFlags::empty());
}

/// The app's one rename of a person's file: one entry of an open folder into `files/` of a Trash. `NOREPLACE` means it
/// can never take the place of anything.
#[expect(
    clippy::disallowed_methods,
    reason = "Move to Trash: the one rename in tidewise-core, as the person, never replacing (decision 0023)"
)]
fn rename_into_trash(
    from: BorrowedFd<'_>,
    name: &OsStr,
    files: BorrowedFd<'_>,
    as_name: &OsStr,
) -> Result<(), Errno> {
    if !is_plain_name(name) || !is_plain_name(as_name) {
        return Err(Errno::INVAL);
    }
    renameat_with(from, name, files, as_name, RenameFlags::NOREPLACE)
}

#[cfg(test)]
mod tests;
