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
use tidewise_helper_protocol::{Activity, TransactionItem};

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

/// Most names read in the folder pacman makes its `download-*` folder in: a package cache holds thousands of files.
pub const MAX_ROOT_ENTRIES: usize = 100_000;
/// Most names read in the lists' download folder: two per repository at a time.
pub const MAX_LIST_ENTRIES: usize = 64;

/// How many names may be read before the answer is "unknown".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub root: usize,
    pub folder: usize,
}

/// Follows one pacman run's downloads. Made **before** pacman starts, so that only `download-*` folders that were not
/// there then are ever read.
#[derive(Debug)]
pub struct DownloadWatch {}

impl DownloadWatch {
    /// The packages of the confirmed list, downloaded under the cache folder `root`.
    pub fn packages(root: PathBuf, transaction: &[TransactionItem]) -> Self {
        let caps = Caps {
            root: MAX_ROOT_ENTRIES,
            // At most a file and its signature per package at a time, and some room.
            folder: transaction.len().saturating_mul(2).saturating_add(64),
        };
        Self::packages_with(root, transaction, caps)
    }

    /// The package lists, downloaded under `root` (the private `sync/`).
    pub fn lists(root: PathBuf) -> Self {
        let caps = Caps {
            root: MAX_ROOT_ENTRIES,
            folder: MAX_LIST_ENTRIES,
        };
        Self::lists_with(root, caps)
    }

    pub fn packages_with(_root: PathBuf, _transaction: &[TransactionItem], _caps: Caps) -> Self {
        DownloadWatch {}
    }

    pub fn lists_with(_root: PathBuf, _caps: Caps) -> Self {
        DownloadWatch {}
    }

    /// What can be said now. `None` while there is no new download folder.
    pub fn sample(&mut self) -> Option<Activity> {
        None
    }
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

    // ---- the sampler ---------------------------------------------------------------------------------------

    use std::os::unix::fs::symlink;
    use tidewise_helper_protocol::{ListBytes, RepoName};

    const GO: &str = "go-2:1.27.4-1-x86_64.pkg.tar.zst";
    const VIM: &str = "vim-9.1-2-x86_64.pkg.tar.xz";

    fn item(name: &str, version: &str) -> TransactionItem {
        TransactionItem {
            repo: "extra".to_string(),
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    fn go_and_vim() -> Vec<TransactionItem> {
        vec![item("go", "2:1.27.4-1"), item("vim", "9.1-2")]
    }

    fn write(path: PathBuf, bytes: usize) {
        fs::write(path, vec![0u8; bytes]).unwrap();
    }

    fn packages(bytes: u64, files_done: u32, current: Option<u32>) -> Option<Activity> {
        Some(Activity::Packages {
            bytes,
            files_done,
            current,
        })
    }

    fn watch(temp: &TempDir) -> DownloadWatch {
        DownloadWatch::packages(temp.0.clone(), &go_and_vim())
    }

    fn download_folder(temp: &TempDir, name: &str) -> PathBuf {
        let folder = temp.join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn nothing_is_said_until_a_download_folder_appears() {
        let temp = TempDir::new("none");
        let mut watch = watch(&temp);
        assert_eq!(watch.sample(), None);
        write(temp.join(GO), 10);
        assert_eq!(watch.sample(), None);
        download_folder(&temp, "download-new");
        assert_eq!(watch.sample(), packages(0, 0, None));
    }

    #[test]
    fn only_the_confirmed_packages_real_files_are_counted() {
        let temp = TempDir::new("names");
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(format!("{GO}.part")), 100);
        // A look-alike prefix, another version, extra suffixes, signatures.
        for other in [
            "go-tools-2:1.27.4-1-x86_64.pkg.tar.zst",
            "go-2:1.27.4-10-x86_64.pkg.tar.zst",
            "go-1.27.4-1-x86_64.pkg.tar.zst",
            "go-2:1.27.4-1-x86_64.pkg.tar.zst.evil",
            "go-2:1.27.4-1-x86_64.pkg.tar.zst.part.evil",
            "go-2:1.27.4-1-x86_64.pkg.tar.evil",
            "go-2:1.27.4-1-x86_64.pkg.tar.zst.sig",
            "go-2:1.27.4-1-x86_64.pkg.tar.zst.sig.part",
            "go-2:1.27.4-1-.pkg.tar.zst",
            "go-2:1.27.4-1.pkg.tar.zst",
            "go-2:1.27.4-1-x86_64",
        ] {
            write(folder.join(other), 1_000);
        }
        // A link and a folder named like confirmed packages.
        write(temp.join("big"), 5_000);
        symlink(temp.join("big"), folder.join(VIM)).unwrap();
        symlink(temp.join("big"), folder.join(format!("{VIM}.part"))).unwrap();
        fs::create_dir(folder.join("go-2:1.27.4-1-x86_64.pkg.tar.gz")).unwrap();
        assert_eq!(watch.sample(), packages(100, 0, Some(0)));
    }

    #[test]
    fn a_download_folder_that_was_there_before_or_is_not_a_folder_is_ignored() {
        let temp = TempDir::new("baseline");
        let old = download_folder(&temp, "download-old");
        write(old.join(GO), 777);
        let mut watch = watch(&temp);
        assert_eq!(watch.sample(), None);
        let elsewhere = temp.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        write(elsewhere.join(GO), 999);
        symlink(&elsewhere, temp.join("download-link")).unwrap();
        write(temp.join("download-file"), 5);
        assert_eq!(watch.sample(), None);
        let new = download_folder(&temp, "download-new");
        write(new.join(format!("{VIM}.part")), 20);
        assert_eq!(watch.sample(), packages(20, 0, Some(1)));
    }

    #[test]
    fn bytes_keep_each_files_highest_size_through_rename_and_removal() {
        let temp = TempDir::new("high-water");
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-a");
        write(folder.join(format!("{GO}.part")), 300);
        assert_eq!(watch.sample(), packages(300, 0, Some(0)));
        // The part is renamed (it ends a little bigger); it is counted once.
        fs::rename(folder.join(format!("{GO}.part")), folder.join(GO)).unwrap();
        write(folder.join(GO), 310);
        assert_eq!(watch.sample(), packages(310, 1, None));
        // Everything is moved out: nothing to say, and nothing is forgotten.
        fs::rename(folder.join(GO), temp.join(GO)).unwrap();
        fs::remove_dir(&folder).unwrap();
        assert_eq!(watch.sample(), None);
        let second = download_folder(&temp, "download-b");
        write(second.join(format!("{VIM}.part")), 5);
        assert_eq!(watch.sample(), packages(315, 1, Some(1)));
        // A file that shrinks (a restarted download) does not take bytes back.
        write(second.join(format!("{VIM}.part")), 1);
        assert_eq!(watch.sample(), packages(315, 1, Some(1)));
    }

    #[test]
    fn a_file_that_finishes_between_two_looks_is_counted() {
        let temp = TempDir::new("fast");
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(GO), 400);
        write(folder.join(VIM), 50);
        assert_eq!(watch.sample(), packages(450, 2, None));
    }

    #[test]
    fn the_current_package_is_the_one_that_grew_most_and_stays_while_it_waits() {
        let temp = TempDir::new("current");
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        let go = folder.join(format!("{GO}.part"));
        let vim = folder.join(format!("{VIM}.part"));
        write(go.clone(), 10);
        write(vim.clone(), 40);
        assert_eq!(watch.sample(), packages(50, 0, Some(1)));
        write(go.clone(), 100);
        write(vim.clone(), 41);
        assert_eq!(watch.sample(), packages(141, 0, Some(0)));
        assert_eq!(watch.sample(), packages(141, 0, Some(0)));
        fs::rename(&go, folder.join(GO)).unwrap();
        assert_eq!(watch.sample(), packages(141, 1, None));
    }

    #[test]
    fn too_many_names_anywhere_means_unknown_from_then_on() {
        let caps = Caps { root: 3, folder: 2 };
        let items = go_and_vim();
        // The root, already at the start.
        let temp = TempDir::new("cap-baseline");
        for n in 0..4 {
            write(temp.join(&format!("f{n}")), 1);
        }
        let mut watch = DownloadWatch::packages_with(temp.0.clone(), &items, caps);
        assert_eq!(watch.sample(), Some(Activity::Unknown));
        // The root, later.
        let temp = TempDir::new("cap-later");
        let mut watch = DownloadWatch::packages_with(temp.0.clone(), &items, caps);
        for n in 0..4 {
            write(temp.join(&format!("f{n}")), 1);
        }
        assert_eq!(watch.sample(), Some(Activity::Unknown));
        // The download folder: never a partial sum, and not again after it.
        let temp = TempDir::new("cap-folder");
        let mut watch = DownloadWatch::packages_with(temp.0.clone(), &items, caps);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(GO), 1);
        write(folder.join(VIM), 1);
        assert_eq!(watch.sample(), packages(2, 2, None));
        write(folder.join("third"), 1);
        assert_eq!(watch.sample(), Some(Activity::Unknown));
        fs::remove_file(folder.join("third")).unwrap();
        assert_eq!(watch.sample(), Some(Activity::Unknown));
    }

    #[test]
    fn a_root_that_is_missing_has_no_old_folders_and_one_that_cannot_be_read_is_unknown() {
        let temp = TempDir::new("missing-root");
        let root = temp.join("cache");
        let mut watch = DownloadWatch::packages(root.clone(), &go_and_vim());
        assert_eq!(watch.sample(), None);
        fs::create_dir_all(root.join("download-new")).unwrap();
        assert_eq!(watch.sample(), packages(0, 0, None));
        write(temp.join("a-file"), 1);
        let mut watch = DownloadWatch::packages(temp.join("a-file"), &go_and_vim());
        assert_eq!(watch.sample(), Some(Activity::Unknown));
    }

    // ---- the package lists ---------------------------------------------------------------------------------

    fn list(repo: &str, bytes: u64, done: bool) -> ListBytes {
        ListBytes {
            repo: RepoName::new(repo).unwrap(),
            bytes,
            done,
        }
    }

    #[test]
    fn the_package_lists_are_followed_by_repository() {
        let temp = TempDir::new("lists");
        write(temp.join("core.db"), 999);
        let mut watch = DownloadWatch::lists(temp.0.clone());
        let folder = download_folder(&temp, "download-new");
        write(folder.join("extra.db.part"), 200);
        write(folder.join("core.db.part"), 0);
        for other in ["local.db.part", "-x.db.part", "extra.files.part", ".db"] {
            write(folder.join(other), 50);
        }
        symlink(temp.join("core.db"), folder.join("linked.db")).unwrap();
        assert_eq!(
            watch.sample(),
            Some(Activity::Lists(vec![
                list("core", 0, false),
                list("extra", 200, false)
            ]))
        );
        // An unchanged list: its part goes and only the signature is asked for (seen on a real mirror).
        fs::remove_file(folder.join("core.db.part")).unwrap();
        write(folder.join("core.db.sig.part"), 0);
        fs::rename(folder.join("extra.db.part"), folder.join("extra.db")).unwrap();
        assert_eq!(
            watch.sample(),
            Some(Activity::Lists(vec![
                list("core", 0, true),
                list("extra", 200, true)
            ]))
        );
    }

    #[test]
    fn more_lists_than_the_cap_are_unknown() {
        let temp = TempDir::new("many-lists");
        let mut watch = DownloadWatch::lists(temp.0.clone());
        let folder = download_folder(&temp, "download-new");
        for n in 0..17 {
            write(folder.join(format!("r{n}.db.part")), 1);
        }
        assert_eq!(watch.sample(), Some(Activity::Unknown));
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
