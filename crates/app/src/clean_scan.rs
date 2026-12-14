//! What the Cleaner reads of the package cache and the journal (decision 0022), with the helper's own rules, so the
//! screen never offers what the helper refuses. Read-only, no Slint. The app caches and the Trash are read by
//! `tidewise-core` directly.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use tidewise_helper_protocol::CleanPackageCache;
use tidewise_journal::{Age, Journal, TrimPlan, plan_trim};
use tidewise_pacman::{
    CacheEntry, CacheRefusal, CleanPlan, KeepCount, PacmanError, Ticked, plan_clean, read_cache_dir,
};

/// Why no package group is offered at all: the helper would plan something else, or refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackagesBlocked {
    /// A `CacheDir` the person can't read. The helper is root and reads it, so the two lists could differ for ever.
    UnreadableFolder(PathBuf),
    /// `DBPath` is not the usual one, as `pacman-conf` wrote it. The helper refuses such a machine.
    MovedDatabase(String),
}

/// The package cache folders as read, and what the lists are worked out from.
#[derive(Debug, Clone, Default)]
pub struct PackageScan {
    /// Folders left out, with why. One that does not exist is not named.
    pub skipped: Vec<(PathBuf, CacheRefusal)>,
    pub blocked: Option<PackagesBlocked>,
    /// The entries of each usable folder, in `CacheDir` order.
    listings: Vec<Vec<CacheEntry>>,
    /// The folder of each listing.
    folders: Vec<PathBuf>,
    installed: Vec<(String, String)>,
    current: Vec<(String, String)>,
}

impl PackageScan {
    /// Reads `folders` as the helper would: `owner` is the only user a folder may belong to (root, outside the tests),
    /// and `current` is what `CleanMethod` keeps.
    pub fn read(
        folders: &[PathBuf],
        owner: u32,
        installed: Vec<(String, String)>,
        current: Vec<(String, String)>,
        moved_database: Option<String>,
    ) -> Self {
        let mut scan = Self {
            installed,
            current,
            blocked: moved_database.map(PackagesBlocked::MovedDatabase),
            ..Self::default()
        };
        // Device and inode: a folder listed twice is read once, as the helper does.
        let mut seen = HashSet::new();
        for folder in folders {
            match read_cache_dir(folder, owner) {
                Ok(entries) => {
                    let identity = fs::metadata(folder).map(|found| (found.dev(), found.ino()));
                    if identity.is_ok_and(|identity| seen.insert(identity)) {
                        scan.listings.push(entries);
                        scan.folders.push(folder.clone());
                    }
                }
                Err(CacheRefusal::Unreadable(io::ErrorKind::NotFound)) => {}
                Err(CacheRefusal::Unreadable(_)) => {
                    let blocked = PackagesBlocked::UnreadableFolder(folder.clone());
                    scan.blocked.get_or_insert(blocked);
                }
                Err(refusal) => {
                    if !scan.skipped.iter().any(|(named, _)| named == folder) {
                        scan.skipped.push((folder.clone(), refusal));
                    }
                }
            }
        }
        // Nothing is planned from a part of what the helper would see.
        if scan.blocked.is_some() {
            scan.listings.clear();
        }
        scan
    }

    /// The cache folders that were read.
    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    /// The space each package file takes on disk, its signature with it, over every folder that holds that name.
    pub fn sizes(&self) -> HashMap<String, u64> {
        let mut sizes: HashMap<String, u64> = HashMap::new();
        for entry in self.listings.iter().flatten() {
            let name = entry
                .file_name
                .strip_suffix(".sig")
                .unwrap_or(&entry.file_name);
            *sizes.entry(name.to_string()).or_default() += entry.disk_bytes;
        }
        sizes
    }

    /// The capped lists for these ticks, by the function the helper plans with.
    pub fn plan(&self, keep: KeepCount, ticked: Ticked) -> CleanPlan {
        let listings: Vec<&[CacheEntry]> = self.listings.iter().map(Vec::as_slice).collect();
        plan_clean(&listings, &self.installed, &self.current, keep, ticked)
    }

    /// The helper request for these ticks and how many files wait for the next clean. `None`: nothing to remove.
    pub fn request(&self, keep: KeepCount, ticked: Ticked) -> Option<(CleanPackageCache, usize)> {
        let plan = self.plan(keep, ticked);
        if plan.old_versions.is_empty() && plan.removed_apps.is_empty() {
            return None;
        }
        let request = CleanPackageCache {
            keep: keep.get(),
            old_versions: plan.old_versions.into_iter().collect(),
            removed_apps: plan.removed_apps.into_iter().collect(),
        };
        Some((request, plan.waiting))
    }
}

/// The package cache of this machine.
pub fn read_packages() -> Result<PackageScan, PacmanError> {
    let folders = tidewise_pacman::cache_dirs()?;
    let installed = tidewise_pacman::installed_packages()?
        .into_iter()
        .map(|package| (package.name, package.version))
        .collect();
    let current = tidewise_pacman::versions_to_keep()?;
    let moved = tidewise_pacman::moved_database()?;
    Ok(PackageScan::read(&folders, 0, installed, current, moved))
}

/// A file of the plan is in both journal folders, so the helper would refuse the trim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameInTwoFolders;

/// The files a trim of `age` would remove, only if the helper would accept them.
pub fn trim_plan(journal: &Journal, age: Age, now_us: u64) -> Result<TrimPlan, NameInTwoFolders> {
    let plan = plan_trim(&journal.files, age, now_us);
    let doubled = plan.files.iter().any(|file| {
        file.path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| journal.in_two_folders.contains(name))
    });
    if doubled {
        return Err(NameInTwoFolders);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use tidewise_journal::{Content, JournalFile};

    use super::*;
    use crate::testing::TempDir;

    const BOTH: Ticked = Ticked {
        old_versions: true,
        removed_apps: true,
    };

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn file(name: &str, version: &str) -> String {
        format!("{name}-{version}-1-any.pkg.tar.zst")
    }

    fn folder(path: PathBuf, files: &[String]) -> PathBuf {
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        for name in files {
            fs::write(path.join(name), "data").unwrap();
        }
        path
    }

    fn scan(folders: &[PathBuf]) -> PackageScan {
        let installed = vec![("a".to_string(), "3.0-1".to_string())];
        PackageScan::read(folders, me(), installed, Vec::new(), None)
    }

    fn keep_one() -> KeepCount {
        KeepCount::new(1).unwrap()
    }

    #[test]
    fn folders_the_helper_would_leave_out_are_left_out_and_named() {
        let temp = TempDir::new("scan-folders");
        let good = folder(temp.path().join("good"), &[file("b", "1.0")]);
        let open = folder(temp.path().join("open"), &[file("c", "1.0")]);
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        let repo = folder(
            temp.path().join("repo"),
            &["my.db".to_string(), file("d", "1.0")],
        );
        let link = temp.path().join("link");
        symlink(&good, &link).unwrap();
        let found = scan(&[
            link.clone(),
            good.clone(),
            temp.path().join("missing"),
            open.clone(),
            good.clone(),
            repo.clone(),
        ]);
        assert_eq!(
            found.skipped,
            [
                (link, CacheRefusal::IsALink),
                (open, CacheRefusal::NotRootsAlone),
                (repo, CacheRefusal::HoldsRepository),
            ]
        );
        let (request, waiting) = found.request(keep_one(), BOTH).unwrap();
        assert_eq!(request.removed_apps, [file("b", "1.0")]);
        assert_eq!(waiting, 0);
    }

    #[test]
    fn a_request_holds_the_ticked_groups_of_the_helpers_own_plan() {
        let temp = TempDir::new("scan-request");
        let files = [
            file("a", "1.0"),
            file("a", "2.0"),
            file("a", "3.0"),
            file("b", "1.0"),
        ];
        let found = scan(&[folder(temp.path().join("pkg"), &files)]);
        let (request, _) = found.request(keep_one(), BOTH).unwrap();
        assert_eq!(
            request,
            CleanPackageCache {
                keep: 1,
                old_versions: vec![file("a", "1.0"), file("a", "2.0")],
                removed_apps: vec![file("b", "1.0")],
            }
        );
        let only_removed = Ticked {
            old_versions: false,
            removed_apps: true,
        };
        let (request, _) = found.request(keep_one(), only_removed).unwrap();
        assert_eq!(request.old_versions, Vec::<String>::new());
        let none = Ticked {
            old_versions: false,
            removed_apps: false,
        };
        assert_eq!(found.request(keep_one(), none), None);
        assert_eq!(scan(&[]).request(keep_one(), BOTH), None);
    }

    /// The same names the helper's tests confirm and remove, so the two lists cannot differ.
    #[test]
    fn past_the_cap_the_request_holds_the_first_five_thousand() {
        let temp = TempDir::new("scan-cap");
        let gone = |i: usize| format!("gone{i:05}-1-1-any.pkg.tar.zst");
        let files: Vec<String> = (0..=5_000).map(gone).collect();
        let found = scan(&[folder(temp.path().join("pkg"), &files)]);
        let (request, waiting) = found.request(keep_one(), BOTH).unwrap();
        assert_eq!(request.removed_apps, files[..5_000]);
        assert_eq!(waiting, 1);
    }

    #[test]
    fn a_files_size_includes_its_signature_in_every_folder() {
        let temp = TempDir::new("scan-sizes");
        let signature = format!("{}.sig", file("b", "1.0"));
        let one = folder(temp.path().join("one"), &[file("b", "1.0"), signature]);
        let two = folder(temp.path().join("two"), &[file("b", "1.0")]);
        let found = scan(&[one.clone(), two.clone()]);
        assert_eq!(found.folders(), [one, two]);
        let block = found.sizes()[&file("b", "1.0")] / 3;
        assert!(block > 0);
        assert_eq!(found.sizes()[&file("b", "1.0")], 3 * block);
        assert_eq!(found.sizes().len(), 1);
    }

    #[test]
    fn a_folder_the_person_cannot_read_blocks_the_package_groups() {
        let temp = TempDir::new("scan-closed");
        let good = folder(temp.path().join("good"), &[file("b", "1.0")]);
        let closed = folder(temp.path().join("closed"), &[file("c", "1.0")]);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let found = scan(&[good, closed.clone()]);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(found.request(keep_one(), BOTH), None);
        assert_eq!(
            found.blocked,
            Some(PackagesBlocked::UnreadableFolder(closed))
        );
    }

    #[test]
    fn a_moved_database_blocks_the_package_groups() {
        let temp = TempDir::new("scan-moved");
        let good = folder(temp.path().join("good"), &[file("b", "1.0")]);
        let found = PackageScan::read(
            &[good],
            me(),
            Vec::new(),
            Vec::new(),
            Some("/srv/pacman".to_string()),
        );
        assert_eq!(found.request(keep_one(), BOTH), None);
        assert_eq!(
            found.blocked,
            Some(PackagesBlocked::MovedDatabase("/srv/pacman".to_string()))
        );
    }

    fn old(folder: &str, name: &str) -> JournalFile {
        JournalFile {
            path: Path::new(folder).join(name),
            disk_bytes: 4096,
            content: Content::Archived {
                head_us: 1,
                tail_us: 2,
            },
        }
    }

    #[test]
    fn a_trim_with_a_file_in_both_folders_is_not_offered() {
        let name =
            "system@0123456789abcdef0123456789abcdef-0000000000000001-0000000000000007.journal";
        let mut journal = Journal {
            files: vec![old("/var/log/journal/x", name)],
            ..Journal::default()
        };
        let now = u64::MAX / 2;
        assert_eq!(
            trim_plan(&journal, Age::OneWeek, now).unwrap().files.len(),
            1
        );
        journal.in_two_folders.insert(name.to_string());
        assert_eq!(
            trim_plan(&journal, Age::OneWeek, now),
            Err(NameInTwoFolders)
        );
    }
}
