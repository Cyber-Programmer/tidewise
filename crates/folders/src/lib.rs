//! The one rule for a folder Tidewise cleans, a package cache or a journal folder (decision 0022, threats T-20 and
//! T-31). The root helper opens with it before it removes anything, and the app's read side calls the same function, so
//! the screen never offers what the helper refuses.
#![forbid(unsafe_code)]

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, fstat, openat2};
use rustix::io::Errno;

/// Write permission for the group and for others.
const OTHERS_CAN_WRITE: u32 = 0o022;

#[cfg(test)]
mod testing;

/// Why a folder is not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderRefusal {
    /// Nothing there.
    Missing,
    /// The folder, or a folder above it, is a link.
    Linked,
    NotAFolder,
    /// Not the owner's, or group or others can write to it. With an ACL the group bits are its mask.
    NotOwners,
    Unreadable(io::ErrorKind),
}

/// Opens `path` if it is `owner`'s (root, outside the tests), nobody else may write to it and no part of the path is a
/// link.
///
/// `openat2` with `RESOLVE_NO_SYMLINKS` refuses a link in any part of the path in one step, so there is no gap between
/// a check and the use. A kernel without it (older than 5.6) makes every folder unreadable.
pub fn open_root_folder(path: &Path, owner: u32) -> Result<OwnedFd, FolderRefusal> {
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
        Errno::NOTDIR => FolderRefusal::NotAFolder,
        other => unreadable(other),
    })?;
    let stat = fstat(&handle).map_err(unreadable)?;
    if stat.st_uid != owner || stat.st_mode & OTHERS_CAN_WRITE != 0 {
        return Err(FolderRefusal::NotOwners);
    }
    Ok(handle)
}

fn unreadable(error: Errno) -> FolderRefusal {
    FolderRefusal::Unreadable(io::Error::from(error).kind())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A folder of mine that only I can write to, whatever the umask.
    fn folder(name: &str) -> TempDir {
        let temp = TempDir::new(name);
        set_mode(temp.path(), 0o755);
        temp
    }

    fn refusal(path: &Path, owner: u32) -> FolderRefusal {
        open_root_folder(path, owner).unwrap_err()
    }

    #[test]
    fn the_owners_folder_is_opened_with_or_without_a_slash() {
        let temp = folder("own");
        let slashed = temp.path().join("");
        for path in [temp.path(), slashed.as_path()] {
            let handle = open_root_folder(path, me()).unwrap();
            let opened = rustix::fs::fstat(&handle).unwrap();
            assert_eq!(opened.st_ino, fs::metadata(temp.path()).unwrap().ino());
        }
        set_mode(temp.path(), 0o700);
        assert!(open_root_folder(temp.path(), me()).is_ok());
    }

    #[test]
    fn a_link_anywhere_on_the_way_is_refused() {
        let real = folder("real");
        fs::create_dir(real.path().join("pkg")).unwrap();
        let holder = folder("holder");
        let link = holder.path().join("cache");
        symlink(real.path(), &link).unwrap();
        for path in [
            link.clone(),
            link.join(""),
            link.join("pkg"),
            link.join("none"),
        ] {
            assert_eq!(refusal(&path, me()), FolderRefusal::Linked, "{path:?}");
        }
    }

    #[test]
    fn someone_elses_folder_or_one_others_can_write_to_is_refused() {
        let temp = folder("mode");
        assert_eq!(refusal(temp.path(), me() + 1), FolderRefusal::NotOwners);
        for mode in [0o775, 0o757, 0o1777, 0o2775] {
            set_mode(temp.path(), mode);
            assert_eq!(
                refusal(temp.path(), me()),
                FolderRefusal::NotOwners,
                "{mode:o}"
            );
        }
        // The journal's folders are setgid and group-readable.
        set_mode(temp.path(), 0o2755);
        assert!(open_root_folder(temp.path(), me()).is_ok());
    }

    #[test]
    fn nothing_a_file_or_a_closed_folder_is_not_opened() {
        let temp = folder("not");
        let file = temp.path().join("file");
        fs::write(&file, b"").unwrap();
        assert_eq!(
            refusal(&temp.path().join("none"), me()),
            FolderRefusal::Missing
        );
        assert_eq!(refusal(&file, me()), FolderRefusal::NotAFolder);
        assert_eq!(
            refusal(&file.join("below"), me()),
            FolderRefusal::NotAFolder
        );
        let closed = temp.path().join("closed");
        fs::create_dir(&closed).unwrap();
        set_mode(&closed, 0o000);
        let found = refusal(&closed, me());
        set_mode(&closed, 0o700);
        assert_eq!(
            found,
            FolderRefusal::Unreadable(io::ErrorKind::PermissionDenied)
        );
    }
}
