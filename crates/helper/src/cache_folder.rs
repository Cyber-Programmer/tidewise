//! The helper's handle on one folder it cleans, a package cache or a journal folder, and its one way to remove a file
//! from it (WBS 8.1 and 8.6, decision 0022, threats T-20 and T-31).
//!
//! The folder is opened once, with no link followed anywhere on the way to it, and everything after that is relative to
//! the handle: a folder swapped or renamed later changes nothing here.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat, unlinkat,
};
use rustix::io::Errno;
use tidewise_names::{JournalName, parse_journal_name};
use tidewise_pacman::{CacheEntry, EntryKind, parse_cache_name};

/// Write permission for the group and for others.
const OTHERS_CAN_WRITE: u32 = 0o022;

/// Why a cache folder is not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderRefusal {
    /// Nothing there, so nothing to clean.
    Missing,
    /// The folder, or a folder above it, is a link.
    Linked,
    /// Not a folder, cannot be read, not owned by root, or others can write to it.
    Unusable,
    /// It holds a package repository's database. Seen in the listing, so `open` never says it.
    HoldsRepository,
}

/// What happened to one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Gone, and its space is free: it had no other name.
    Removed {
        freed_bytes: u64,
    },
    /// Gone, but a hard link elsewhere still holds its data.
    RemovedLinked,
    AlreadyGone,
    /// No longer a regular file, so it was left alone.
    NotAFile,
    /// Another file has the name now, so it was left alone.
    Replaced,
    /// It could not be looked at or removed.
    Failed,
    /// The removal reported success and the name is still there.
    StillThere,
}

/// What the look before a removal saw.
struct Seen {
    /// Device and inode.
    identity: (u64, u64),
    disk_bytes: u64,
    linked: bool,
}

/// Which names a folder's files are removed by, fixed when it is opened: package files and their signatures, or
/// archived journal files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderNames {
    PackageCache,
    ArchivedJournal,
}

#[derive(Debug)]
pub struct CacheFolder {
    handle: OwnedFd,
    names: FolderNames,
}

impl CacheFolder {
    /// `owner` is the only user the folder may belong to: root, outside the tests.
    ///
    /// `openat2` with `RESOLVE_NO_SYMLINKS` refuses a link in any part of the path in one step, so there is no gap
    /// between a check and the use. A kernel without it (older than 5.6) makes every folder unusable.
    pub fn open(path: &Path, owner: u32, names: FolderNames) -> Result<CacheFolder, FolderRefusal> {
        let path: PathBuf = path.components().collect();
        let handle = openat2(
            CWD,
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|error| match error {
            Errno::NOENT => FolderRefusal::Missing,
            Errno::LOOP => FolderRefusal::Linked,
            _ => FolderRefusal::Unusable,
        })?;
        let stat = fstat(&handle).map_err(|_| FolderRefusal::Unusable)?;
        if stat.st_uid != owner || stat.st_mode & OTHERS_CAN_WRITE != 0 {
            return Err(FolderRefusal::Unusable);
        }
        Ok(CacheFolder { handle, names })
    }

    /// The device and inode, to tell two names of one folder apart from two folders.
    pub fn identity(&self) -> io::Result<(u64, u64)> {
        let stat = fstat(&self.handle)?;
        Ok((stat.st_dev, stat.st_ino))
    }

    /// Every entry, each looked at without following links.
    pub fn entries(&self) -> io::Result<Vec<CacheEntry>> {
        let mut entries = Vec::new();
        for found in Dir::read_from(&self.handle)? {
            let found = found?;
            let name = found.file_name();
            if name == c"." || name == c".." {
                continue;
            }
            let stat = match statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                // Gone since the listing: simply not there.
                Err(Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            };
            entries.push(CacheEntry {
                // A name that is not UTF-8 gets replacement characters, which no package name allows.
                file_name: name.to_string_lossy().into_owned(),
                kind: match FileType::from_raw_mode(stat.st_mode) {
                    FileType::RegularFile => EntryKind::File,
                    FileType::Directory => EntryKind::Folder,
                    FileType::Symlink => EntryKind::Link,
                    _ => EntryKind::Other,
                },
                bytes: u64::try_from(stat.st_size).unwrap_or(0),
                disk_bytes: disk_bytes(&stat),
            });
        }
        Ok(entries)
    }

    /// Removes one file with a name of this folder's kind, if it is a regular file.
    pub fn remove(&self, name: &str) -> Removal {
        match self.look(name) {
            Ok(seen) => self.unlink_seen(name, seen),
            Err(why) => why,
        }
    }

    /// The device and inode of one entry, not followed if it is a link.
    pub fn file_identity(&self, name: &str) -> io::Result<(u64, u64)> {
        let stat = statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok((stat.st_dev, stat.st_ino))
    }

    /// Like `remove`, only while the name is still the file `identity` was taken from.
    pub fn remove_same(&self, name: &str, identity: (u64, u64)) -> Removal {
        match self.look_same(name, identity) {
            Ok(seen) => self.unlink_seen(name, seen),
            Err(why) => why,
        }
    }

    fn look_same(&self, name: &str, identity: (u64, u64)) -> Result<Seen, Removal> {
        let seen = self.look(name)?;
        if seen.identity != identity {
            return Err(Removal::Replaced);
        }
        Ok(seen)
    }

    fn look(&self, name: &str) -> Result<Seen, Removal> {
        // Neither kind of name has a `/`, so it can only mean an entry of this folder.
        let known = match self.names {
            FolderNames::PackageCache => parse_cache_name(name).is_ok(),
            FolderNames::ArchivedJournal => {
                matches!(parse_journal_name(name), Some(JournalName::Archived { .. }))
            }
        };
        if !known {
            return Err(Removal::Failed);
        }
        let stat =
            statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|error| match error {
                Errno::NOENT => Removal::AlreadyGone,
                _ => Removal::Failed,
            })?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(Removal::NotAFile);
        }
        Ok(Seen {
            identity: (stat.st_dev, stat.st_ino),
            disk_bytes: disk_bytes(&stat),
            linked: stat.st_nlink > 1,
        })
    }

    /// The helper's one removal from a cache folder. `unlinkat` never follows a link and never removes a folder, so
    /// whatever took the file's place since the look, nothing outside this folder is touched.
    #[expect(
        clippy::disallowed_methods,
        reason = "the helper's one unlinkat: a regular package or archived journal file of an opened folder, decision 0022"
    )]
    fn unlink_seen(&self, name: &str, seen: Seen) -> Removal {
        match unlinkat(&self.handle, name, AtFlags::empty()) {
            Ok(()) => {}
            Err(Errno::NOENT) => return Removal::AlreadyGone,
            Err(_) => return Removal::Failed,
        }
        self.look_again(name, seen)
    }

    /// The second look: a file is never counted as removed unless its name is really gone.
    fn look_again(&self, name: &str, seen: Seen) -> Removal {
        match statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) if seen.linked => Removal::RemovedLinked,
            Err(Errno::NOENT) => Removal::Removed {
                freed_bytes: seen.disk_bytes,
            },
            _ => Removal::StillThere,
        }
    }
}

/// The space a file takes: `st_blocks` counts units of 512 bytes.
fn disk_bytes(stat: &Stat) -> u64 {
    u64::try_from(stat.st_blocks)
        .unwrap_or(0)
        .saturating_mul(512)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;
    use tidewise_pacman::EntryKind;

    const NAME: &str = "a-1.0-1-any.pkg.tar.zst";

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn folder_at(path: &Path) -> PathBuf {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_path_buf()
    }

    fn open(path: &Path) -> CacheFolder {
        CacheFolder::open(path, me(), FolderNames::PackageCache).unwrap()
    }

    fn open_journal(path: &Path) -> CacheFolder {
        CacheFolder::open(path, me(), FolderNames::ArchivedJournal).unwrap()
    }

    fn refusal(path: &Path, owner: u32) -> FolderRefusal {
        CacheFolder::open(path, owner, FolderNames::PackageCache).unwrap_err()
    }

    fn there(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    #[test]
    fn a_plain_folder_of_the_owner_opens_with_or_without_a_trailing_slash() {
        let temp = TempDir::new("cache-open");
        let path = folder_at(&temp.join("pkg"));
        for path in [&path, &path.join("")] {
            assert!(CacheFolder::open(path, me(), FolderNames::PackageCache).is_ok());
        }
    }

    #[test]
    fn a_linked_folder_is_refused_and_so_is_a_folder_under_a_link() {
        let temp = TempDir::new("cache-linked");
        folder_at(&temp.join("real/pkg"));
        symlink(temp.join("real/pkg"), temp.join("folder-link")).unwrap();
        symlink(temp.join("real"), temp.join("parent-link")).unwrap();
        for path in [
            temp.join("folder-link"),
            temp.join("folder-link").join(""),
            temp.join("parent-link/pkg"),
        ] {
            assert_eq!(refusal(&path, me()), FolderRefusal::Linked, "{path:?}");
        }
    }

    #[test]
    fn a_folder_of_someone_else_or_one_others_can_write_to_is_refused() {
        let temp = TempDir::new("cache-owner");
        let path = folder_at(&temp.join("pkg"));
        assert_eq!(refusal(&path, me() + 1), FolderRefusal::Unusable);
        for mode in [0o775, 0o757, 0o1777] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(refusal(&path, me()), FolderRefusal::Unusable, "{mode:o}");
        }
    }

    #[test]
    fn a_missing_folder_is_missing_and_a_file_is_unusable() {
        let temp = TempDir::new("cache-missing");
        fs::write(temp.join("file"), "x").unwrap();
        assert_eq!(refusal(&temp.join("none"), me()), FolderRefusal::Missing);
        assert_eq!(refusal(&temp.join("file"), me()), FolderRefusal::Unusable);
    }

    #[test]
    fn entries_say_what_each_name_is_without_following_links() {
        let temp = TempDir::new("cache-entries");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(NAME), [0; 10]).unwrap();
        fs::create_dir(path.join("download-x")).unwrap();
        symlink("/etc/passwd", path.join("link")).unwrap();
        let mut entries = open(&path).entries().unwrap();
        entries.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        let seen: Vec<(&str, EntryKind)> = entries
            .iter()
            .map(|entry| (entry.file_name.as_str(), entry.kind))
            .collect();
        assert_eq!(
            seen,
            [
                (NAME, EntryKind::File),
                ("download-x", EntryKind::Folder),
                ("link", EntryKind::Link),
            ]
        );
        assert_eq!(entries[0].bytes, 10);
    }

    #[test]
    fn two_names_of_one_folder_have_one_identity() {
        let temp = TempDir::new("cache-identity");
        let one = folder_at(&temp.join("one"));
        let two = folder_at(&temp.join("two"));
        let identity = |path: &Path| open(path).identity().unwrap();
        assert_eq!(identity(&one), identity(&one.join("")));
        assert_ne!(identity(&one), identity(&two));
    }

    #[test]
    fn a_regular_file_is_removed_and_its_disk_space_counted() {
        let temp = TempDir::new("cache-remove");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(NAME), [1; 5000]).unwrap();
        let blocks = fs::metadata(path.join(NAME)).unwrap().blocks() * 512;
        assert_eq!(
            open(&path).remove(NAME),
            Removal::Removed {
                freed_bytes: blocks
            }
        );
        assert!(!there(&path.join(NAME)));
    }

    #[test]
    fn a_file_with_a_second_hard_link_is_removed_and_frees_nothing() {
        let temp = TempDir::new("cache-hardlink");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(NAME), [1; 5000]).unwrap();
        fs::hard_link(path.join(NAME), temp.join("other")).unwrap();
        assert_eq!(open(&path).remove(NAME), Removal::RemovedLinked);
        assert!(!there(&path.join(NAME)));
        assert_eq!(fs::read(temp.join("other")).unwrap().len(), 5000);
    }

    #[test]
    fn a_link_or_a_folder_under_a_package_name_is_left_alone() {
        let temp = TempDir::new("cache-not-a-file");
        let path = folder_at(&temp.join("pkg"));
        fs::write(temp.join("precious"), "keep me").unwrap();
        symlink(temp.join("precious"), path.join(NAME)).unwrap();
        fs::create_dir(path.join("b-1-1-any.pkg.tar.zst")).unwrap();
        let folder = open(&path);
        assert_eq!(folder.remove(NAME), Removal::NotAFile);
        assert_eq!(folder.remove("b-1-1-any.pkg.tar.zst"), Removal::NotAFile);
        assert!(there(&path.join(NAME)));
        assert!(there(&path.join("b-1-1-any.pkg.tar.zst")));
        assert_eq!(fs::read(temp.join("precious")).unwrap(), b"keep me");
    }

    #[test]
    fn a_name_that_is_not_a_package_file_is_never_removed() {
        let temp = TempDir::new("cache-name");
        let path = folder_at(&temp.join("pkg"));
        fs::write(temp.join(NAME), "outside").unwrap();
        fs::write(path.join("notes.txt"), "x").unwrap();
        let folder = open(&path);
        for name in ["notes.txt", &format!("../{NAME}"), ".."] {
            assert_eq!(folder.remove(name), Removal::Failed, "{name}");
        }
        assert!(there(&path.join("notes.txt")));
        assert!(there(&temp.join(NAME)));
    }

    #[test]
    fn a_missing_file_is_already_gone() {
        let temp = TempDir::new("cache-gone");
        let path = folder_at(&temp.join("pkg"));
        assert_eq!(open(&path).remove(NAME), Removal::AlreadyGone);
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test swaps its own file for a link between the look and the removal"
    )]
    fn a_link_swapped_in_after_the_look_is_removed_itself_and_its_target_survives() {
        let temp = TempDir::new("cache-swap");
        let path = folder_at(&temp.join("pkg"));
        fs::write(temp.join("precious"), "keep me").unwrap();
        fs::write(path.join(NAME), "old").unwrap();
        let folder = open(&path);
        let Ok(seen) = folder.look(NAME) else {
            panic!("the file was not seen");
        };
        fs::remove_file(path.join(NAME)).unwrap();
        symlink(temp.join("precious"), path.join(NAME)).unwrap();
        folder.unlink_seen(NAME, seen);
        assert!(!there(&path.join(NAME)));
        assert_eq!(fs::read(temp.join("precious")).unwrap(), b"keep me");
    }

    /// Review 8.1 R-05: something that puts the file back as fast as it goes, or a filesystem that only says it removed.
    #[test]
    fn a_name_still_there_after_the_removal_is_never_counted_as_removed() {
        let temp = TempDir::new("cache-still-there");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(NAME), "x").unwrap();
        let folder = open(&path);
        let seen = || Seen {
            identity: (0, 0),
            disk_bytes: 4096,
            linked: false,
        };
        assert_eq!(folder.look_again(NAME, seen()), Removal::StillThere);
        assert_eq!(
            folder.look_again("b-1-1-any.pkg.tar.zst", seen()),
            Removal::Removed { freed_bytes: 4096 }
        );
    }

    #[test]
    fn a_folder_that_opens_and_cannot_be_listed_is_an_error_not_an_empty_folder() {
        let temp = TempDir::new("cache-unlistable");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(NAME), "x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let listed = open(&path).entries();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(listed.is_err(), "{listed:?}");
    }

    #[test]
    fn a_folder_that_refuses_the_removal_reports_it_failed() {
        let temp = TempDir::new("cache-failed");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(NAME), "x").unwrap();
        let folder = open(&path);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(folder.remove(NAME), Removal::Failed);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(there(&path.join(NAME)));
    }

    const ARCHIVED: &str =
        "system@0123456789abcdef0123456789abcdef-0000000000000001-000660c361ae522b.journal";

    #[test]
    fn a_journal_folder_removes_archived_files_and_no_other_name() {
        let temp = TempDir::new("journal-names");
        let path = folder_at(&temp.join("journal"));
        let others = [
            "system.journal",
            "user-1000.journal",
            "system@000660c361ae522b-0123456789abcdef.journal~",
            NAME,
            "notes.txt",
        ];
        for name in others.iter().chain([&ARCHIVED]) {
            fs::write(path.join(name), [1; 5000]).unwrap();
        }
        let folder = open_journal(&path);
        for name in others {
            assert_eq!(folder.remove(name), Removal::Failed, "{name}");
            assert!(there(&path.join(name)), "{name}");
        }
        assert!(matches!(folder.remove(ARCHIVED), Removal::Removed { .. }));
        assert!(!there(&path.join(ARCHIVED)));
    }

    #[test]
    fn a_cache_folder_never_removes_a_journal_file() {
        let temp = TempDir::new("cache-journal-name");
        let path = folder_at(&temp.join("pkg"));
        fs::write(path.join(ARCHIVED), "x").unwrap();
        assert_eq!(open(&path).remove(ARCHIVED), Removal::Failed);
        assert!(there(&path.join(ARCHIVED)));
    }

    /// journald's folders are setgid: `root:systemd-journal 2755`.
    #[test]
    fn a_setgid_folder_that_only_its_owner_writes_opens() {
        let temp = TempDir::new("journal-setgid");
        let path = folder_at(&temp.join("journal"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o2755)).unwrap();
        open_journal(&path);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o2775)).unwrap();
        let refused = CacheFolder::open(&path, me(), FolderNames::ArchivedJournal).unwrap_err();
        assert_eq!(refused, FolderRefusal::Unusable);
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test replaces its own file between the look and the removal"
    )]
    fn a_file_replaced_since_it_was_looked_at_is_left_alone() {
        let temp = TempDir::new("journal-replaced");
        let path = folder_at(&temp.join("journal"));
        fs::write(temp.join("precious"), "keep me").unwrap();
        fs::write(path.join(ARCHIVED), "old").unwrap();
        let folder = open_journal(&path);
        let seen = folder.file_identity(ARCHIVED).unwrap();

        fs::remove_file(path.join(ARCHIVED)).unwrap();
        symlink(temp.join("precious"), path.join(ARCHIVED)).unwrap();
        assert_eq!(folder.remove_same(ARCHIVED, seen), Removal::NotAFile);

        fs::remove_file(path.join(ARCHIVED)).unwrap();
        // Another regular file: a hard link keeps the first one's inode from being given out again.
        fs::write(temp.join("new"), "new").unwrap();
        fs::hard_link(temp.join("new"), path.join(ARCHIVED)).unwrap();
        assert_eq!(
            folder.remove_same(ARCHIVED, seen_elsewhere(seen)),
            Removal::Replaced
        );
        assert!(there(&path.join(ARCHIVED)));
        assert_eq!(fs::read(temp.join("precious")).unwrap(), b"keep me");
    }

    /// An identity that is not the file now there.
    fn seen_elsewhere((device, inode): (u64, u64)) -> (u64, u64) {
        (device, inode.wrapping_add(1_000_000_000))
    }

    #[test]
    fn the_same_file_is_removed() {
        let temp = TempDir::new("journal-same");
        let path = folder_at(&temp.join("journal"));
        fs::write(path.join(ARCHIVED), "old").unwrap();
        let folder = open_journal(&path);
        let seen = folder.file_identity(ARCHIVED).unwrap();
        assert!(matches!(
            folder.remove_same(ARCHIVED, seen),
            Removal::Removed { .. }
        ));
        assert!(!there(&path.join(ARCHIVED)));
    }
}
