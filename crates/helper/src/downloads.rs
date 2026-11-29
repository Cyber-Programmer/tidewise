//! How far pacman's downloads are, read from the files it writes (WBS 6.17).
//!
//! Off a terminal pacman prints a package's line only after every download has finished (measured), so the files are
//! the only live sign. The helper reads **names and sizes only**: it never opens a file in these folders, never
//! follows a link there, and never changes anything. `DownloadUser` can write in a download folder, so what is in it
//! is outside data: no name from it reaches the app (a package is named by its place in the confirmed list, a list by
//! a repository name that passes the allow-list).
//!
//! The figures are advisory. Anything that cannot be measured is "unknown" or nothing, never a guess.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{StatVfsMountFlags, statvfs};

/// Most cache folders read from `pacman-conf CacheDir`.
pub const MAX_CACHE_FOLDERS: usize = 16;
/// Longest cache folder path taken, in bytes.
const MAX_FOLDER_BYTES: usize = 4096;

/// The folders of `pacman-conf CacheDir`, in order. `None` if any line is not a plain absolute path, or there are none
/// or too many: then there are no download figures (the job itself does not care).
pub fn parse_cache_folders(stdout: &str) -> Option<Vec<PathBuf>> {
    let body = stdout.strip_suffix('\n').unwrap_or(stdout);
    let mut folders = Vec::new();
    for line in body.split('\n') {
        let path = Path::new(line);
        let plain = path.is_absolute()
            && line.len() <= MAX_FOLDER_BYTES
            && !line.chars().any(char::is_control)
            && !path.components().any(|part| part == Component::ParentDir);
        if !plain || folders.len() >= MAX_CACHE_FOLDERS {
            return None;
        }
        folders.push(path.to_path_buf());
    }
    Some(folders)
}

/// What pacman would find at a cache folder's path (measured in `tests/container/tests/pacman_cachedir.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    /// Nothing there: pacman creates it and downloads into it.
    Missing,
    /// A folder with a write bit on a writable filesystem: pacman downloads into it.
    Usable,
    /// A folder without a write bit, or on a read-only filesystem: pacman goes to the next one.
    PassedOver,
    /// Anything else, a file for one: pacman fails, so there is nothing to watch.
    Unusable,
}

pub fn folder_state(path: &Path) -> FolderState {
    // `metadata` follows a link, as pacman does.
    match fs::metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => FolderState::Missing,
        Ok(found) if found.is_dir() => {
            let read_only = statvfs(path)
                .is_ok_and(|filesystem| filesystem.f_flag.contains(StatVfsMountFlags::RDONLY));
            if read_only || found.permissions().mode() & 0o222 == 0 {
                FolderState::PassedOver
            } else {
                FolderState::Usable
            }
        }
        _ => FolderState::Unusable,
    }
}

/// The folder pacman downloads into: the first listed one it does not pass over.
pub fn pick_cache_folder(
    folders: &[PathBuf],
    state: impl Fn(&Path) -> FolderState,
) -> Option<PathBuf> {
    for folder in folders {
        match state(folder) {
            FolderState::PassedOver => {}
            FolderState::Missing | FolderState::Usable => return Some(folder.clone()),
            FolderState::Unusable => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    // ---- pacman-conf CacheDir ------------------------------------------------------------------------------

    #[test]
    fn the_cache_folders_are_read_in_order() {
        assert_eq!(
            parse_cache_folders("/var/cache/pacman/pkg/\n"),
            Some(paths(&["/var/cache/pacman/pkg/"]))
        );
        assert_eq!(
            parse_cache_folders("/a\n/b c/d\n"),
            Some(paths(&["/a", "/b c/d"]))
        );
    }

    #[test]
    fn anything_that_is_not_a_plain_absolute_path_gives_no_folders() {
        let many = "/a\n".repeat(MAX_CACHE_FOLDERS + 1);
        let long = format!("/{}\n", "a".repeat(4096));
        for text in [
            "",
            "\n",
            "relative\n",
            "/a\n\n/b\n",
            "/a/../etc\n",
            "/..\n",
            "/a\0b\n",
            "/a\tb\n",
            "/a\r\n",
            "/a\nrelative\n",
            many.as_str(),
            long.as_str(),
        ] {
            assert_eq!(parse_cache_folders(text), None, "{text:?}");
        }
        assert_eq!(
            parse_cache_folders(&"/a\n".repeat(MAX_CACHE_FOLDERS)).map(|f| f.len()),
            Some(MAX_CACHE_FOLDERS)
        );
    }

    // ---- which folder --------------------------------------------------------------------------------------

    fn picked(states: &[(&str, FolderState)]) -> Option<PathBuf> {
        let folders: Vec<PathBuf> = states.iter().map(|(p, _)| PathBuf::from(p)).collect();
        pick_cache_folder(&folders, |path| {
            states
                .iter()
                .find(|(p, _)| Path::new(p) == path)
                .map(|(_, s)| *s)
                .unwrap()
        })
    }

    #[test]
    fn the_first_folder_pacman_does_not_pass_over_is_watched() {
        use FolderState::{Missing, PassedOver, Unusable, Usable};
        let a = Some(PathBuf::from("/a"));
        let b = Some(PathBuf::from("/b"));
        assert_eq!(picked(&[("/a", Usable), ("/b", Usable)]), a);
        assert_eq!(picked(&[("/a", Missing), ("/b", Usable)]), a);
        assert_eq!(picked(&[("/a", PassedOver), ("/b", Usable)]), b);
        assert_eq!(picked(&[("/a", PassedOver), ("/b", Missing)]), b);
        // pacman fails on it and does not move on.
        assert_eq!(picked(&[("/a", Unusable), ("/b", Usable)]), None);
        assert_eq!(picked(&[("/a", PassedOver), ("/b", PassedOver)]), None);
        assert_eq!(picked(&[]), None);
    }

    #[test]
    fn the_real_state_of_a_folder_is_read() {
        let temp = TempDir::new("states");
        let usable = temp.join("usable");
        let locked = temp.join("locked");
        let file = temp.join("file");
        fs::create_dir(&usable).unwrap();
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        fs::write(&file, b"x").unwrap();
        assert_eq!(folder_state(&usable), FolderState::Usable);
        assert_eq!(folder_state(&locked), FolderState::PassedOver);
        assert_eq!(folder_state(&file), FolderState::Unusable);
        assert_eq!(folder_state(&temp.join("none")), FolderState::Missing);
        assert_eq!(folder_state(&file.join("below")), FolderState::Unusable);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }
}
