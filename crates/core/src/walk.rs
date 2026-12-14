//! Measures a folder without ever following a link or leaving its file system (decision 0022). Read-only, with limits
//! so a huge or deep tree cannot hang the app. Used for the app caches and the Trash.
//!
//! It works with paths, so a folder swapped for a link while it is being walked would be followed: the worst case is
//! a wrong size. Code that deletes must walk by open folder handles instead.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

/// How far a walk goes before it gives up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Entries looked at, for one measured folder.
    pub entries: u64,
    /// Levels below the measured folder.
    pub depth: usize,
    /// For the whole scan, on the caller's clock.
    pub time: Duration,
}

impl Default for Limits {
    /// A real `~/.cache` holds tens of thousands of files and is 9 levels deep.
    fn default() -> Self {
        Self {
            entries: 200_000,
            depth: 64,
            time: Duration::from_secs(10),
        }
    }
}

/// Which limit stopped a walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Entries,
    Depth,
    Time,
}

/// A size for the screen: the whole of it, or only what was counted before a limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    Whole(u64),
    AtLeast(u64),
}

impl Counted {
    /// The sum, for a review of several things: "at least" as soon as one of them is.
    pub fn total(sizes: impl IntoIterator<Item = Counted>) -> Counted {
        sizes
            .into_iter()
            .fold(Counted::Whole(0), |sum, size| match (sum, size) {
                (Counted::Whole(a), Counted::Whole(b)) => Counted::Whole(a.saturating_add(b)),
                (
                    Counted::Whole(a) | Counted::AtLeast(a),
                    Counted::Whole(b) | Counted::AtLeast(b),
                ) => Counted::AtLeast(a.saturating_add(b)),
            })
    }
}

/// What a walk found. With `partial` set every number is "at least".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Measured {
    /// The files' sizes as `ls` shows them.
    pub bytes: u64,
    /// The space taken on disk, folders and links included, as `du` shows it. This is the size to show.
    pub disk_bytes: u64,
    pub files: u64,
    pub folders: u64,
    pub links: u64,
    /// On another file system: not entered, not counted in the sizes.
    pub other_device: u64,
    /// Another user's: not entered, not counted in the sizes.
    pub other_owner: u64,
    pub unreadable: u64,
    pub partial: Option<Limit>,
}

/// Where a walk may go: one file system, one owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub device: u64,
    pub owner: u32,
}

/// Measures `folder`, itself included (a file or a link is measured alone). `elapsed` is the time since the scan began.
pub fn measure(
    folder: &Path,
    place: Place,
    limits: &Limits,
    elapsed: &dyn Fn() -> Duration,
) -> Measured {
    let mut walk = Walk {
        place,
        found: Measured::default(),
        sized: HashSet::new(),
    };
    if elapsed() >= limits.time {
        walk.found.partial = Some(Limit::Time);
        return walk.found;
    }
    match fs::symlink_metadata(folder) {
        Ok(metadata) if walk.may_count(&metadata) => {
            walk.size(&metadata);
            if !metadata.is_dir() {
                if metadata.is_symlink() {
                    walk.found.links = 1;
                } else {
                    walk.found.files = 1;
                }
                return walk.found;
            }
        }
        Ok(_) => return walk.found,
        Err(error) => {
            walk.failed(&error);
            return walk.found;
        }
    }

    // Folders still to list, with their level. A list of its own, so no depth of tree can overflow the stack.
    let mut pending = vec![(folder.to_path_buf(), 0_usize)];
    let mut looked_at = 0;
    'walk: while let Some((folder, level)) = pending.pop() {
        let listing = match fs::read_dir(&folder) {
            Ok(listing) => listing,
            Err(error) => {
                walk.failed(&error);
                continue;
            }
        };
        for entry in listing {
            if elapsed() >= limits.time {
                walk.found.partial = Some(Limit::Time);
                break 'walk;
            }
            if looked_at >= limits.entries {
                walk.found.partial = Some(Limit::Entries);
                break 'walk;
            }
            looked_at += 1;
            // `DirEntry::metadata` does not follow links.
            let (path, metadata) = match entry.and_then(|entry| {
                let metadata = entry.metadata()?;
                Ok((entry.path(), metadata))
            }) {
                Ok(found) => found,
                Err(error) => {
                    walk.failed(&error);
                    continue;
                }
            };
            if !walk.may_count(&metadata) {
                continue;
            }
            walk.size(&metadata);
            let kind = metadata.file_type();
            if kind.is_symlink() {
                walk.found.links += 1;
            } else if kind.is_dir() {
                walk.found.folders += 1;
                if level + 1 < limits.depth {
                    pending.push((path, level + 1));
                } else {
                    walk.found.partial = Some(Limit::Depth);
                }
            } else {
                walk.found.files += 1;
            }
        }
    }
    walk.found
}

struct Walk {
    place: Place,
    found: Measured,
    /// Files with more than one name, by (device, inode), already sized.
    sized: HashSet<(u64, u64)>,
}

impl Walk {
    /// Whether an entry is on this file system and this owner's; counts it when it is not.
    fn may_count(&mut self, metadata: &Metadata) -> bool {
        if metadata.dev() != self.place.device {
            self.found.other_device += 1;
            false
        } else if metadata.uid() != self.place.owner {
            self.found.other_owner += 1;
            false
        } else {
            true
        }
    }

    fn size(&mut self, metadata: &Metadata) {
        let many_names = !metadata.is_dir() && metadata.nlink() > 1;
        if many_names && !self.sized.insert((metadata.dev(), metadata.ino())) {
            return;
        }
        let on_disk = metadata.blocks().saturating_mul(512);
        self.found.disk_bytes = self.found.disk_bytes.saturating_add(on_disk);
        if metadata.is_file() {
            self.found.bytes = self.found.bytes.saturating_add(metadata.len());
        }
    }

    /// Something that is gone since it was listed is simply not there.
    fn failed(&mut self, error: &io::Error) {
        if error.kind() != io::ErrorKind::NotFound {
            self.found.unreadable += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::testing::TempDir;

    fn place(folder: &Path) -> Place {
        let metadata = fs::symlink_metadata(folder).unwrap();
        Place {
            device: metadata.dev(),
            owner: metadata.uid(),
        }
    }

    fn no_time() -> Duration {
        Duration::ZERO
    }

    fn measured(folder: &Path, limits: Limits) -> Measured {
        measure(folder, place(folder), &limits, &no_time)
    }

    fn disk(path: &Path) -> u64 {
        fs::symlink_metadata(path).unwrap().blocks() * 512
    }

    #[test]
    fn files_and_folders_are_counted_with_both_sizes() {
        let top = TempDir::new("walk");
        let sub = top.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(top.path().join("a"), vec![0; 100]).unwrap();
        fs::write(sub.join("b"), vec![0; 5000]).unwrap();

        let found = measured(top.path(), Limits::default());
        assert_eq!((found.files, found.folders, found.bytes), (2, 1, 5100));
        assert_eq!(
            found.disk_bytes,
            disk(top.path()) + disk(&sub) + disk(&top.path().join("a")) + disk(&sub.join("b"))
        );
        assert_eq!(found.partial, None);
    }

    /// The Trash measures items that are not folders.
    #[test]
    fn a_file_or_a_link_measured_itself_counts_as_one_entry() {
        let top = TempDir::new("single");
        let file = top.path().join("file");
        fs::write(&file, vec![0; 100]).unwrap();
        let link = top.path().join("link");
        symlink(top.path(), &link).unwrap();
        let found = measure(&file, place(top.path()), &Limits::default(), &no_time);
        assert_eq!(
            found,
            Measured {
                files: 1,
                bytes: 100,
                disk_bytes: disk(&file),
                ..Measured::default()
            }
        );
        let found = measure(&link, place(top.path()), &Limits::default(), &no_time);
        assert_eq!(
            found,
            Measured {
                links: 1,
                disk_bytes: disk(&link),
                ..Measured::default()
            }
        );
    }

    #[test]
    fn a_link_is_counted_and_never_followed() {
        let top = TempDir::new("links");
        let outside = TempDir::new("outside");
        fs::write(outside.path().join("big"), vec![0; 100_000]).unwrap();
        symlink(outside.path(), top.path().join("folder-link")).unwrap();
        symlink(outside.path().join("big"), top.path().join("file-link")).unwrap();

        let found = measured(top.path(), Limits::default());
        assert_eq!(
            (found.links, found.files, found.folders, found.bytes),
            (2, 0, 0, 0)
        );
        assert!(found.disk_bytes < 100_000);
    }

    #[test]
    fn a_file_with_two_names_is_sized_once() {
        let top = TempDir::new("hard");
        fs::write(top.path().join("a"), vec![0; 5000]).unwrap();
        fs::hard_link(top.path().join("a"), top.path().join("b")).unwrap();
        let found = measured(top.path(), Limits::default());
        assert_eq!((found.files, found.bytes), (2, 5000));
        assert_eq!(
            found.disk_bytes,
            disk(top.path()) + disk(&top.path().join("a"))
        );
    }

    #[test]
    fn another_owner_or_another_file_system_is_counted_and_not_entered() {
        let top = TempDir::new("owner");
        fs::write(top.path().join("a"), vec![0; 100]).unwrap();
        let mine = place(top.path());
        let limits = Limits::default();
        let not_mine = Place {
            owner: mine.owner + 1,
            ..mine
        };
        let elsewhere = Place {
            device: mine.device + 1,
            ..mine
        };
        let found = measure(top.path(), not_mine, &limits, &no_time);
        assert_eq!(
            found,
            Measured {
                other_owner: 1,
                ..Measured::default()
            }
        );
        let found = measure(top.path(), elsewhere, &limits, &no_time);
        assert_eq!(
            found,
            Measured {
                other_device: 1,
                ..Measured::default()
            }
        );
    }

    #[test]
    fn a_folder_that_cannot_be_opened_is_counted() {
        let top = TempDir::new("closed");
        let closed = top.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::write(closed.join("hidden"), b"x").unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let found = measured(top.path(), Limits::default());
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!((found.unreadable, found.folders, found.files), (1, 1, 0));
    }

    #[test]
    fn the_entry_cap_stops_the_walk_and_says_so() {
        let top = TempDir::new("many");
        for number in 0..10 {
            fs::write(top.path().join(number.to_string()), b"x").unwrap();
        }
        let limits = Limits {
            entries: 4,
            ..Limits::default()
        };
        let found = measured(top.path(), limits);
        assert_eq!((found.files, found.partial), (4, Some(Limit::Entries)));
        // Exactly as many entries as the cap is not partial.
        let limits = Limits {
            entries: 10,
            ..Limits::default()
        };
        assert_eq!(measured(top.path(), limits).partial, None);
    }

    #[test]
    fn the_depth_cap_leaves_deeper_levels_out_and_says_so() {
        let top = TempDir::new("deep");
        fs::create_dir_all(top.path().join("a/b/c")).unwrap();
        fs::write(top.path().join("a/b/c/file"), b"x").unwrap();
        fs::write(top.path().join("beside"), b"x").unwrap();
        let limits = Limits {
            depth: 2,
            ..Limits::default()
        };
        let found = measured(top.path(), limits);
        assert_eq!((found.folders, found.files), (2, 1));
        assert_eq!(found.partial, Some(Limit::Depth));
    }

    #[test]
    fn the_time_cap_stops_the_walk_on_the_callers_clock() {
        let top = TempDir::new("slow");
        for number in 0..10 {
            fs::write(top.path().join(number.to_string()), b"x").unwrap();
        }
        // Each look at the clock is a second later.
        let ticks = Cell::new(0);
        let clock = || {
            ticks.set(ticks.get() + 1);
            Duration::from_secs(ticks.get())
        };
        let limits = Limits {
            time: Duration::from_secs(5),
            ..Limits::default()
        };
        let found = measure(top.path(), place(top.path()), &limits, &clock);
        assert_eq!(found.partial, Some(Limit::Time));
        assert!(found.files < 10, "{}", found.files);
        // A scan already out of time looks at nothing.
        let late = measure(top.path(), place(top.path()), &limits, &|| {
            Duration::from_secs(9)
        });
        assert_eq!(
            late,
            Measured {
                partial: Some(Limit::Time),
                ..Measured::default()
            }
        );
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a test takes a folder away in the middle of a walk, inside its own TempDir"
    )]
    #[test]
    fn a_folder_that_vanishes_mid_walk_is_not_an_error() {
        let top = TempDir::new("vanish");
        let gone = top.path().join("gone");
        fs::create_dir(&gone).unwrap();
        // The clock is asked for each entry: taking the folder away there happens between its listing and its own.
        let calls = Cell::new(0);
        let clock = || {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                fs::remove_dir(&gone).unwrap();
            }
            Duration::ZERO
        };
        let found = measure(top.path(), place(top.path()), &Limits::default(), &clock);
        // The walk did reach the entry: once for the folder, once for it.
        assert_eq!(calls.get(), 2);
        assert_eq!(
            (found.folders, found.unreadable, found.partial),
            (0, 0, None)
        );
    }
}
