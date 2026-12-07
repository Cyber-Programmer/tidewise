//! How far pacman's downloads are, read from the files it writes (WBS 6.17).
//!
//! Off a terminal pacman prints a package's line only after every download has finished (measured), so the files are
//! the only live sign. The helper reads **names and sizes only**: it never opens a file in these folders, never
//! follows a link there, and never changes anything. `DownloadUser` can write in a download folder, so what is in it
//! is outside data: no name from it reaches the app (a package is named by its place in the confirmed list, a list by
//! a repository name that passes the allow-list).
//!
//! The figures are advisory. Anything that cannot be measured is "unknown" or nothing, never a guess.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{StatVfsMountFlags, statvfs};
use tidewise_helper_protocol::{Activity, ListBytes, MAX_LISTS, RepoName, TransactionItem};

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

/// pacman makes one folder with this name for a batch of downloads, and moves the files out when all are there.
const DOWNLOAD_PREFIX: &str = "download-";
/// More new download folders than this at once is not one pacman run.
const MAX_NEW_FOLDERS: usize = 4;
/// What may follow `.pkg.tar` in a package file's name. `.sig` is not one of them: signatures are not counted.
const PACKAGE_EXTENSIONS: [&str; 9] = [
    "", ".zst", ".xz", ".gz", ".bz2", ".lrz", ".lzo", ".lz4", ".Z",
];

/// Why nothing can be said: a cap was hit, or a folder could not be read.
struct Unmeasurable;

/// `<name>-<version>-<arch>.pkg.tar[.ext][.part]`: the `<name>-<version>` and whether the file is complete.
pub fn package_file(file: &str) -> Option<(&str, bool)> {
    let (base, complete) = match file.strip_suffix(".part") {
        Some(base) => (base, false),
        None => (file, true),
    };
    let (stem, extension) = base.rsplit_once(".pkg.tar")?;
    if !PACKAGE_EXTENSIONS.contains(&extension) {
        return None;
    }
    let (name_and_version, arch) = stem.rsplit_once('-')?;
    let plain = !arch.is_empty() && arch.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    plain.then_some((name_and_version, complete))
}

/// `<repo>.db[.part]`: the repository and whether the file is complete.
pub fn list_file(file: &str) -> Option<(RepoName, bool)> {
    let (base, complete) = match file.strip_suffix(".part") {
        Some(base) => (base, false),
        None => (file, true),
    };
    let repo = RepoName::new(base.strip_suffix(".db")?)?;
    Some((repo, complete))
}

/// The real folders named `download-*` in `root`. A link is not a folder here: `file_type` does not follow it.
fn download_folders(root: &Path, cap: usize) -> Result<Vec<OsString>, Unmeasurable> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        // Not made yet: there is nothing in it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Unmeasurable),
    };
    let mut found = Vec::new();
    for (count, entry) in entries.enumerate() {
        let entry = entry.map_err(|_| Unmeasurable)?;
        if count >= cap {
            return Err(Unmeasurable);
        }
        let name = entry.file_name();
        let ours = name
            .to_str()
            .is_some_and(|n| n.starts_with(DOWNLOAD_PREFIX));
        if ours && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            found.push(name);
        }
    }
    Ok(found)
}

/// The names and sizes of the real files in a download folder. `None` if the folder is gone. Nothing is opened, and a
/// link is neither followed nor listed.
fn files_in(folder: &Path, cap: usize) -> Result<Option<Vec<(String, u64)>>, Unmeasurable> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Unmeasurable),
    };
    let mut files = Vec::new();
    for (count, entry) in entries.enumerate() {
        let entry = entry.map_err(|_| Unmeasurable)?;
        if count >= cap {
            return Err(Unmeasurable);
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        // A file renamed since it was listed is simply missed this time.
        if let (Ok(name), Ok(found)) = (entry.file_name().into_string(), entry.metadata()) {
            files.push((name, found.len()));
        }
    }
    Ok(Some(files))
}

/// What has been seen of the confirmed packages. `bytes`, `before` and `done` are by place in the confirmed list.
#[derive(Debug)]
struct Packages {
    places: HashMap<String, usize>,
    bytes: Vec<u64>,
    /// The size of the package's own top-level `<file>.part` when pacman had not started yet. pacman resumes it, so
    /// the file in the new download folder starts there; `%s` of the dry run is the size minus this (decision 0019).
    before: Vec<u64>,
    done: Vec<bool>,
    current: Option<usize>,
    /// What the dry run said is still to download (decision 0019); every reading carries it.
    total: Option<u64>,
}

impl Packages {
    fn new(transaction: &[TransactionItem], total: Option<u64>) -> Self {
        Packages {
            places: transaction
                .iter()
                .enumerate()
                .map(|(place, item)| (format!("{}-{}", item.name, item.version), place))
                .collect(),
            bytes: vec![0; transaction.len()],
            before: vec![0; transaction.len()],
            done: vec![false; transaction.len()],
            current: None,
            total,
        }
    }

    /// Takes the sizes of the confirmed packages' unfinished files in the cache folder itself, as they are before
    /// pacman starts. Only a package's own real `.part` counts; the highest one if there are several extensions.
    fn start_from(&mut self, cache_files: &[(String, u64)]) {
        for (name, size) in cache_files {
            let Some((key, false)) = package_file(name) else {
                continue;
            };
            let Some(&place) = self.places.get(key) else {
                continue;
            };
            // The file in the download folder starts from there, so growth is measured from there too.
            if let (Some(before), Some(highest)) =
                (self.before.get_mut(place), self.bytes.get_mut(place))
            {
                *before = (*before).max(*size);
                *highest = *before;
            }
        }
    }

    fn look(&mut self, files: &[(String, u64)]) -> Activity {
        // (bytes grown, place) of the unfinished file that grew most; the lower place wins a tie.
        let mut grown: Option<(u64, usize)> = None;
        let mut unfinished = HashSet::new();
        for (name, size) in files {
            let Some((key, complete)) = package_file(name) else {
                continue;
            };
            let Some(&place) = self.places.get(key) else {
                continue;
            };
            let (Some(highest), Some(done)) = (self.bytes.get_mut(place), self.done.get_mut(place))
            else {
                continue;
            };
            let more = size.saturating_sub(*highest);
            *highest = (*highest).max(*size);
            if complete {
                *done = true;
                continue;
            }
            unfinished.insert(place);
            let beats = grown.is_none_or(|(best, at)| more > best || (more == best && place < at));
            if more > 0 && beats {
                grown = Some((more, place));
            }
        }
        // A package that is only waiting for its next piece stays the current one.
        self.current = grown
            .map(|(_, place)| place)
            .or(self.current.filter(|place| unfinished.contains(place)));
        Activity::Packages {
            // What this run fetched: what is seen minus what was already there, never below 0.
            bytes: self
                .bytes
                .iter()
                .zip(&self.before)
                .fold(0u64, |sum, (seen, before)| {
                    sum.saturating_add(seen.saturating_sub(*before))
                }),
            files_done: u32::try_from(self.done.iter().filter(|done| **done).count())
                .unwrap_or(u32::MAX),
            current: self.current.and_then(|place| u32::try_from(place).ok()),
            total: self.total,
        }
    }
}

/// What has been seen of the package lists, by repository.
#[derive(Debug, Default)]
struct Lists {
    /// The repositories that already have a list. Nothing else is reported.
    known: HashSet<String>,
    seen: BTreeMap<String, ListBytes>,
}

impl Lists {
    fn look(&mut self, files: &[(String, u64)]) -> Result<Activity, Unmeasurable> {
        // Done means: seen before, and no part of it now. An unchanged list never gets a new `.db` (measured).
        for list in self.seen.values_mut() {
            list.done = true;
        }
        for (name, size) in files {
            let Some((repo, complete)) = list_file(name) else {
                continue;
            };
            if !self.known.contains(repo.as_str()) {
                continue;
            }
            if !self.seen.contains_key(repo.as_str()) && self.seen.len() >= MAX_LISTS {
                return Err(Unmeasurable);
            }
            let list = self
                .seen
                .entry(repo.as_str().to_string())
                .or_insert(ListBytes {
                    repo,
                    bytes: 0,
                    done: true,
                });
            list.bytes = list.bytes.max(*size);
            if !complete {
                list.done = false;
            }
        }
        Ok(Activity::Lists(self.seen.values().cloned().collect()))
    }
}

/// The repositories with a list in `folder`. Empty if it cannot be read: then no list is reported.
fn known_repositories(folder: &Path) -> HashSet<String> {
    let Ok(Some(files)) = files_in(folder, MAX_ROOT_ENTRIES).map_err(|_| ()) else {
        return HashSet::new();
    };
    files
        .iter()
        .filter_map(|(name, _)| list_file(name))
        .filter(|(_, complete)| *complete)
        .map(|(repo, _)| repo.as_str().to_string())
        .collect()
}

#[derive(Debug)]
enum Followed {
    Packages(Packages),
    Lists(Lists),
}

/// Follows one pacman run's downloads. Made **before** pacman starts, so that only `download-*` folders that were not
/// there then are ever read.
#[derive(Debug)]
pub struct DownloadWatch {
    root: PathBuf,
    caps: Caps,
    /// The download folders that were there before pacman started.
    before: HashSet<OsString>,
    /// The new ones now being read.
    found: Vec<PathBuf>,
    /// Once something could not be measured, nothing is again: a sum with a hole in it would be wrong.
    unknown: bool,
    followed: Followed,
}

impl DownloadWatch {
    /// The packages of the confirmed list, downloaded under the cache folder `root`.
    pub fn packages(root: PathBuf, transaction: &[TransactionItem], total: u64) -> Self {
        let caps = Caps {
            root: MAX_ROOT_ENTRIES,
            // At most a file and its signature per package at a time, and some room.
            folder: transaction.len().saturating_mul(2).saturating_add(64),
        };
        Self::packages_with(root, transaction, caps, total)
    }

    /// The package lists, downloaded under `root` (the private `sync/`). Only repositories that have a list in
    /// `known_in`, a folder only root can write, are reported: a name from a download folder alone is not believed.
    pub fn lists(root: PathBuf, known_in: &Path) -> Self {
        let caps = Caps {
            root: MAX_ROOT_ENTRIES,
            folder: MAX_LIST_ENTRIES,
        };
        Self::lists_with(root, caps, known_in)
    }

    pub fn packages_with(
        root: PathBuf,
        transaction: &[TransactionItem],
        caps: Caps,
        total: u64,
    ) -> Self {
        let mut packages = Packages::new(transaction, Some(total));
        // Read now, before pacman starts. If the folder cannot be read the bytes could not be told from the total, so
        // there is no total at all (never a half figure). `new` below finds the same folder unreadable in nearly every
        // such case and then every reading is "unknown".
        match files_in(&root, caps.root) {
            Ok(Some(files)) => packages.start_from(&files),
            Ok(None) => {}
            Err(Unmeasurable) => packages.total = None,
        }
        Self::new(root, caps, Followed::Packages(packages))
    }

    pub fn lists_with(root: PathBuf, caps: Caps, known_in: &Path) -> Self {
        let lists = Lists {
            known: known_repositories(known_in),
            seen: BTreeMap::new(),
        };
        Self::new(root, caps, Followed::Lists(lists))
    }

    fn new(root: PathBuf, caps: Caps, followed: Followed) -> Self {
        let (before, unknown) = match download_folders(&root, caps.root) {
            Ok(folders) => (folders.into_iter().collect(), false),
            Err(Unmeasurable) => (HashSet::new(), true),
        };
        DownloadWatch {
            root,
            caps,
            before,
            found: Vec::new(),
            unknown,
            followed,
        }
    }

    /// What can be said now. `None` while there is no new download folder.
    pub fn sample(&mut self) -> Option<Activity> {
        if !self.unknown {
            match self.look() {
                Ok(activity) => return activity,
                Err(Unmeasurable) => self.unknown = true,
            }
        }
        Some(Activity::Unknown)
    }

    fn look(&mut self) -> Result<Option<Activity>, Unmeasurable> {
        self.found
            .retain(|folder| fs::symlink_metadata(folder).is_ok_and(|found| found.is_dir()));
        // The root is read only until the new folder is found: a cache holds thousands of files.
        if self.found.is_empty() {
            let new: Vec<PathBuf> = download_folders(&self.root, self.caps.root)?
                .into_iter()
                .filter(|name| !self.before.contains(name))
                .map(|name| self.root.join(name))
                .collect();
            if new.len() > MAX_NEW_FOLDERS {
                return Err(Unmeasurable);
            }
            self.found = new;
        }
        let mut files = Vec::new();
        let mut folders_read = 0;
        for folder in &self.found {
            if let Some(more) = files_in(folder, self.caps.folder)? {
                files.extend(more);
                folders_read += 1;
            }
        }
        if folders_read == 0 {
            return Ok(None);
        }
        Ok(Some(match &mut self.followed {
            Followed::Packages(packages) => packages.look(&files),
            Followed::Lists(lists) => lists.look(&files)?,
        }))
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

    #[expect(
        clippy::disallowed_methods,
        reason = "a test renames its own files, as pacman does, inside its TempDir"
    )]
    fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) {
        fs::rename(from, to).unwrap();
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a test removes its own files inside its TempDir"
    )]
    fn remove(path: impl AsRef<Path>) {
        let path = path.as_ref();
        if path.is_dir() {
            fs::remove_dir(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }

    fn write(path: PathBuf, bytes: usize) {
        fs::write(path, vec![0u8; bytes]).unwrap();
    }

    /// What the dry run said was still to download (decision 0019); every reading carries it.
    const TOTAL: u64 = 5_000_000;

    fn packages(bytes: u64, files_done: u32, current: Option<u32>) -> Option<Activity> {
        Some(Activity::Packages {
            bytes,
            files_done,
            current,
            total: Some(TOTAL),
        })
    }

    fn watch(temp: &TempDir) -> DownloadWatch {
        DownloadWatch::packages(temp.0.clone(), &go_and_vim(), TOTAL)
    }

    #[test]
    fn every_reading_carries_the_total_the_dry_run_gave() {
        let temp = TempDir::new("total");
        let mut watch = DownloadWatch::packages(temp.0.clone(), &go_and_vim(), 123);
        let folder = download_folder(&temp, "download-new");
        for bytes in [0, 10, 40] {
            write(folder.join(format!("{GO}.part")), bytes);
            let Some(Activity::Packages { total, .. }) = watch.sample() else {
                panic!("a reading is expected");
            };
            assert_eq!(total, Some(123), "{bytes}");
        }
        // The lists carry none.
        let lists = DownloadWatch::lists(temp.0.clone(), &temp.0).sample();
        assert!(!matches!(lists, Some(Activity::Packages { .. })));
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

    // ---- a download that resumes an old `.part` (decision 0019) ---------------------------------------------

    /// pacman's `%s` is the size minus a top-level `<file>.part` already in the cache folder, and the next run
    /// resumes that part: the file in the new `download-*` folder starts at the old size. The bytes reported must
    /// start at 0 for what this run fetches, or they would pass the total.
    #[test]
    fn a_part_that_was_in_the_cache_before_pacman_started_is_not_counted_as_downloaded() {
        let temp = TempDir::new("resume");
        write(temp.join(&format!("{GO}.part")), 100);
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(format!("{GO}.part")), 100);
        assert_eq!(watch.sample(), packages(0, 0, None));
        write(folder.join(format!("{GO}.part")), 300);
        assert_eq!(watch.sample(), packages(200, 0, Some(0)));
        // The finished file counts what this run fetched, not the whole file.
        rename(folder.join(format!("{GO}.part")), folder.join(GO));
        assert_eq!(watch.sample(), packages(200, 1, None));
    }

    #[test]
    fn only_a_confirmed_packages_own_real_part_is_a_baseline() {
        let temp = TempDir::new("baseline-names");
        // Another package, a finished file, a signature, a look-alike, a link and a folder: none is go's part.
        write(temp.join("other-1-1-x86_64.pkg.tar.zst.part"), 900);
        write(temp.join(GO), 900);
        write(temp.join(&format!("{GO}.sig.part")), 900);
        write(temp.join("go-2:1.27.4-10-x86_64.pkg.tar.zst.part"), 900);
        write(temp.join("big"), 900);
        symlink(temp.join("big"), temp.join(&format!("{VIM}.part"))).unwrap();
        fs::create_dir(temp.join(&format!("{GO}.part"))).unwrap();
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(format!("{GO}.part")), 40);
        write(folder.join(format!("{VIM}.part")), 25);
        assert_eq!(watch.sample(), packages(65, 0, Some(0)));
    }

    #[test]
    fn a_part_bigger_than_what_is_later_seen_counts_zero_never_a_negative() {
        let temp = TempDir::new("baseline-bigger");
        write(temp.join(&format!("{GO}.part")), 500);
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(format!("{GO}.part")), 100);
        write(folder.join(format!("{VIM}.part")), 30);
        assert_eq!(watch.sample(), packages(30, 0, Some(1)));
    }

    #[test]
    fn a_part_that_appears_after_the_watch_began_is_not_a_baseline() {
        let temp = TempDir::new("baseline-late");
        let mut watch = watch(&temp);
        write(temp.join(&format!("{GO}.part")), 100);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(format!("{GO}.part")), 100);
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
        rename(folder.join(format!("{GO}.part")), folder.join(GO));
        write(folder.join(GO), 310);
        assert_eq!(watch.sample(), packages(310, 1, None));
        // Everything is moved out: nothing to say, and nothing is forgotten.
        rename(folder.join(GO), temp.join(GO));
        remove(&folder);
        assert_eq!(watch.sample(), None);
        let second = download_folder(&temp, "download-b");
        write(second.join(format!("{VIM}.part")), 5);
        assert_eq!(watch.sample(), packages(315, 1, Some(1)));
        // A file that shrinks (a restarted download) does not take bytes back.
        write(second.join(format!("{VIM}.part")), 1);
        assert_eq!(watch.sample(), packages(315, 1, Some(1)));
    }

    #[test]
    fn more_new_download_folders_than_one_run_makes_are_unknown() {
        let temp = TempDir::new("many-folders");
        let mut watch = watch(&temp);
        for n in 0..4 {
            download_folder(&temp, &format!("download-{n}"));
        }
        assert_eq!(watch.sample(), packages(0, 0, None));
        let mut watch = DownloadWatch::packages(temp.join("other"), &go_and_vim(), TOTAL);
        for n in 0..5 {
            download_folder(&temp, &format!("other/download-{n}"));
        }
        assert_eq!(watch.sample(), Some(Activity::Unknown));
    }

    #[test]
    fn a_followed_folder_that_becomes_a_link_is_dropped() {
        let temp = TempDir::new("swapped");
        let mut watch = watch(&temp);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(format!("{VIM}.part")), 5);
        assert_eq!(watch.sample(), packages(5, 0, Some(1)));
        let elsewhere = temp.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        write(elsewhere.join(GO), 999);
        rename(&folder, temp.join("moved"));
        symlink(&elsewhere, &folder).unwrap();
        assert_eq!(watch.sample(), None);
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
        rename(&go, folder.join(GO));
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
        let mut watch = DownloadWatch::packages_with(temp.0.clone(), &items, caps, TOTAL);
        assert_eq!(watch.sample(), Some(Activity::Unknown));
        // The root, later.
        let temp = TempDir::new("cap-later");
        let mut watch = DownloadWatch::packages_with(temp.0.clone(), &items, caps, TOTAL);
        for n in 0..4 {
            write(temp.join(&format!("f{n}")), 1);
        }
        assert_eq!(watch.sample(), Some(Activity::Unknown));
        // The download folder: never a partial sum, and not again after it.
        let temp = TempDir::new("cap-folder");
        let mut watch = DownloadWatch::packages_with(temp.0.clone(), &items, caps, TOTAL);
        let folder = download_folder(&temp, "download-new");
        write(folder.join(GO), 1);
        write(folder.join(VIM), 1);
        assert_eq!(watch.sample(), packages(2, 2, None));
        write(folder.join("third"), 1);
        assert_eq!(watch.sample(), Some(Activity::Unknown));
        remove(folder.join("third"));
        assert_eq!(watch.sample(), Some(Activity::Unknown));
    }

    #[test]
    fn a_root_that_is_missing_has_no_old_folders_and_one_that_cannot_be_read_is_unknown() {
        let temp = TempDir::new("missing-root");
        let root = temp.join("cache");
        let mut watch = DownloadWatch::packages(root.clone(), &go_and_vim(), TOTAL);
        assert_eq!(watch.sample(), None);
        fs::create_dir_all(root.join("download-new")).unwrap();
        assert_eq!(watch.sample(), packages(0, 0, None));
        write(temp.join("a-file"), 1);
        let mut watch = DownloadWatch::packages(temp.join("a-file"), &go_and_vim(), TOTAL);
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

    const MANY: [&str; 17] = [
        "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13",
        "r14", "r15", "r16",
    ];

    /// A stand-in for the real `sync/`: one list per repository, and a signature.
    fn known(temp: &TempDir, repos: &[&str]) -> PathBuf {
        let folder = temp.join("real-sync");
        fs::create_dir_all(&folder).unwrap();
        for repo in repos {
            write(folder.join(format!("{repo}.db")), 1);
            write(folder.join(format!("{repo}.db.sig")), 1);
        }
        folder
    }

    #[test]
    fn a_name_that_is_no_known_repository_is_never_reported() {
        let temp = TempDir::new("unknown-repo");
        let real = known(&temp, &["core"]);
        // A folder and a link in the real folder are not lists.
        fs::create_dir(real.join("folder.db")).unwrap();
        symlink(real.join("core.db"), real.join("linked.db")).unwrap();
        let mut watch = DownloadWatch::lists(temp.0.clone(), &real);
        let folder = download_folder(&temp, "download-new");
        write(folder.join("core.db.part"), 7);
        for junk in [
            "Your.system.is.infected-visit-evil.example.db",
            "folder.db.part",
            "linked.db.part",
            "extra.db",
        ] {
            write(folder.join(junk), 9);
        }
        // Junk does not use up the room for real lists.
        for n in 0..20 {
            write(folder.join(format!("junk{n}.db.part")), 1);
        }
        assert_eq!(
            watch.sample(),
            Some(Activity::Lists(vec![list("core", 7, false)]))
        );
    }

    #[test]
    fn when_the_known_lists_cannot_be_read_none_is_reported() {
        let temp = TempDir::new("no-real-sync");
        let mut watch = DownloadWatch::lists(temp.0.clone(), &temp.join("not-there"));
        write(
            download_folder(&temp, "download-new").join("core.db.part"),
            7,
        );
        assert_eq!(watch.sample(), Some(Activity::Lists(Vec::new())));
    }

    #[test]
    fn the_package_lists_are_followed_by_repository() {
        let temp = TempDir::new("lists");
        write(temp.join("core.db"), 999);
        let mut watch = DownloadWatch::lists(temp.0.clone(), &known(&temp, &["core", "extra"]));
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
        remove(folder.join("core.db.part"));
        write(folder.join("core.db.sig.part"), 0);
        rename(folder.join("extra.db.part"), folder.join("extra.db"));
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
        let mut watch = DownloadWatch::lists(temp.0.clone(), &known(&temp, &MANY));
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
