//! The helper's handle on one package cache folder, and its one way to remove a file from it (WBS 8.1, decision 0022,
//! threat T-20).
//!
//! The folder is opened once, with no link followed anywhere on the way to it, and everything after that is relative to
//! the handle: a folder swapped or renamed later changes nothing here.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use tidewise_pacman::CacheEntry;

/// Why a cache folder is not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderRefusal {
    /// Nothing there, so nothing to clean.
    Missing,
    /// The folder, or a folder above it, is a link.
    Linked,
    /// Not a folder, cannot be read, not owned by root, or others can write to it.
    Unusable,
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
    /// It could not be looked at or removed.
    Failed,
    /// The removal reported success and the name is still there.
    StillThere,
}

/// What the look before a removal saw.
struct Seen {
    disk_bytes: u64,
    linked: bool,
}

#[derive(Debug)]
pub struct CacheFolder {
    handle: OwnedFd,
}

impl CacheFolder {
    /// `owner` is the only user the folder may belong to: root, outside the tests.
    pub fn open(path: &Path, owner: u32) -> Result<CacheFolder, FolderRefusal> {
        let _ = (path, owner);
        Err(FolderRefusal::Unusable)
    }

    /// The device and inode, to tell two names of one folder apart from two folders.
    pub fn identity(&self) -> io::Result<(u64, u64)> {
        let _ = &self.handle;
        Ok((0, 0))
    }

    /// Every entry, each looked at without following links.
    pub fn entries(&self) -> io::Result<Vec<CacheEntry>> {
        Ok(Vec::new())
    }

    /// Removes one package file or signature, if it is a regular file.
    pub fn remove(&self, name: &str) -> Removal {
        match self.look(name) {
            Ok(seen) => self.unlink_seen(name, seen),
            Err(why) => why,
        }
    }

    fn look(&self, _name: &str) -> Result<Seen, Removal> {
        Err(Removal::Failed)
    }

    fn unlink_seen(&self, _name: &str, seen: Seen) -> Removal {
        let _ = (seen.disk_bytes, seen.linked);
        Removal::Failed
    }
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
        CacheFolder::open(path, me()).unwrap()
    }

    fn refusal(path: &Path, owner: u32) -> FolderRefusal {
        CacheFolder::open(path, owner).unwrap_err()
    }

    fn there(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    #[test]
    fn a_plain_folder_of_the_owner_opens_with_or_without_a_trailing_slash() {
        let temp = TempDir::new("cache-open");
        let path = folder_at(&temp.join("pkg"));
        assert!(CacheFolder::open(&path, me()).is_ok());
        assert!(CacheFolder::open(&path.join(""), me()).is_ok());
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
}
