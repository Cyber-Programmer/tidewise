//! Which cached package files the Cleaner may offer to remove (WBS 8.1, decision 0022). Pure: a folder's entries, the
//! installed packages and N go in; two lists come out. The helper will compute the same lists again as root.
//!
//! One cache folder per call: with several `CacheDir`s each keeps its own N, so never fewer are kept than asked.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use tidewise_names::MAX_CLEAN_FILES;

use crate::{EntryKind, NotAPackage, parse_cache_name, vercmp};

/// One entry of a cache folder, as looked at without following links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub file_name: String,
    pub kind: EntryKind,
    /// The size as `ls` shows it.
    pub bytes: u64,
    /// The space it takes on disk.
    pub disk_bytes: u64,
}

/// How many of the newest versions of an installed package stay: 1 to 3, 3 unless the person chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepCount(u8);

impl KeepCount {
    pub fn new(count: u8) -> Option<Self> {
        (1..=3).contains(&count).then_some(Self(count))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl Default for KeepCount {
    fn default() -> Self {
        Self(3)
    }
}

/// A file of a list, by name, with its sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFile {
    pub file_name: String,
    pub bytes: u64,
    pub disk_bytes: u64,
}

/// A package file in a list, with its signature when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheFile {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub package: CachedFile,
    pub signature: Option<CachedFile>,
    /// No package file is there, only its signature: `package` holds the name it had, with no size.
    pub lone_signature: bool,
}

/// Why an entry can be in no list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftBecause {
    NotAPackage(NotAPackage),
    /// Named like a package, but a folder, a link or something else.
    NotAFile(EntryKind),
    /// A `.sig` with no package file beside it.
    LoneSignature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftAlone {
    pub file_name: String,
    pub because: LeftBecause,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeepPlan {
    /// Of installed packages: all but the newest N and the installed version.
    pub old_versions: Vec<CacheFile>,
    /// Every cached file of a package that is not installed.
    pub removed_apps: Vec<CacheFile>,
    pub left_alone: Vec<LeftAlone>,
}

/// Which groups the person ticked: only those are planned, and only those count against the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticked {
    pub old_versions: bool,
    pub removed_apps: bool,
}

/// What one clean removes from one folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderPlan {
    pub old_versions: Vec<CacheFile>,
    pub removed_apps: Vec<CacheFile>,
}

/// One clean over every cache folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanPlan {
    /// One for each folder given, in that order.
    pub folders: Vec<FolderPlan>,
    /// The package file names of each group, each once: what a request names.
    pub old_versions: BTreeSet<String>,
    pub removed_apps: BTreeSet<String>,
    /// Names past the cap, left for the next clean.
    pub waiting: usize,
}

/// The one list of a clean, the app's and the helper's (decision 0022): every folder's `plan_keep`, the ticked groups
/// only, at most `MAX_CLEAN_FILES` package file names in all.
pub fn plan_clean(
    folders: &[&[CacheEntry]],
    installed: &[(String, String)],
    current: &[(String, String)],
    keep: KeepCount,
    ticked: Ticked,
) -> CleanPlan {
    plan_clean_within(folders, installed, current, keep, ticked, MAX_CLEAN_FILES)
}

/// `plan_clean` with another cap, for the fuzz target and the tests. Product code calls `plan_clean`.
pub fn plan_clean_within(
    folders: &[&[CacheEntry]],
    installed: &[(String, String)],
    current: &[(String, String)],
    keep: KeepCount,
    ticked: Ticked,
    cap: usize,
) -> CleanPlan {
    let plans: Vec<KeepPlan> = folders
        .iter()
        .map(|entries| plan_keep(entries, installed, current, keep))
        .collect();
    // A set holds each name once, in byte order. Nothing here looks at a time, so the app and the helper cut the same
    // list at the same place.
    let names = |ticked: bool, group: fn(&KeepPlan) -> &[CacheFile]| -> BTreeSet<String> {
        plans
            .iter()
            .filter(|_| ticked)
            .flat_map(group)
            .map(|file| file.package.file_name.clone())
            .collect()
    };
    let old = names(ticked.old_versions, |plan| &plan.old_versions);
    let removed = names(ticked.removed_apps, |plan| &plan.removed_apps);
    let total = old.len() + removed.len();
    let old_versions: BTreeSet<String> = old.into_iter().take(cap).collect();
    let removed_apps: BTreeSet<String> = removed
        .into_iter()
        .take(cap.saturating_sub(old_versions.len()))
        .collect();
    let waiting = total - old_versions.len() - removed_apps.len();

    let taken = |files: Vec<CacheFile>, names: &BTreeSet<String>| {
        files
            .into_iter()
            .filter(|file| names.contains(&file.package.file_name))
            .collect()
    };
    CleanPlan {
        folders: plans
            .into_iter()
            .map(|plan| FolderPlan {
                old_versions: taken(plan.old_versions, &old_versions),
                removed_apps: taken(plan.removed_apps, &removed_apps),
            })
            .collect(),
        old_versions,
        removed_apps,
        waiting,
    }
}

/// Sorts a cache folder's entries into the two lists. `installed` is (name, version) pairs. Each list is in file
/// name order; a file is in at most one.
pub fn plan_keep(
    entries: &[CacheEntry],
    installed: &[(String, String)],
    current: &[(String, String)],
    keep: KeepCount,
) -> KeepPlan {
    // By file name: a folder holds each name once.
    let mut by_name: BTreeMap<&str, &CacheEntry> = BTreeMap::new();
    for entry in entries {
        by_name.entry(&entry.file_name).or_insert(entry);
    }

    let mut synced: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, version) in current {
        synced.entry(name).or_default().push(version);
    }

    let mut plan = KeepPlan::default();
    let mut packages = Vec::new();
    let mut signatures: BTreeMap<&str, &CacheEntry> = BTreeMap::new();
    for (&file_name, &entry) in &by_name {
        let left = match parse_cache_name(file_name) {
            Err(why) => Some(LeftBecause::NotAPackage(why)),
            Ok(_) if entry.kind != EntryKind::File => Some(LeftBecause::NotAFile(entry.kind)),
            Ok(parsed) if parsed.signature => {
                signatures.insert(file_name, entry);
                None
            }
            Ok(parsed) => {
                packages.push((parsed, entry));
                None
            }
        };
        if let Some(because) = left {
            plan.left_alone.push(LeftAlone {
                file_name: file_name.to_string(),
                because,
            });
        }
    }

    // Package files and arches, each with its files.
    let mut groups: BTreeMap<(String, String), Vec<CacheFile>> = BTreeMap::new();
    for (parsed, entry) in packages {
        let signature = signatures.remove(format!("{}.sig", entry.file_name).as_str());
        groups
            .entry((parsed.name.clone(), parsed.arch.clone()))
            .or_default()
            .push(CacheFile {
                name: parsed.name,
                version: parsed.version,
                arch: parsed.arch,
                package: cached(entry),
                signature: signature.map(cached),
                lone_signature: false,
            });
    }
    // What is left has no package file. One whose version would go goes with that group.
    for (file_name, entry) in signatures {
        match lone_signature(file_name, entry, &by_name, installed, &groups, keep)
            .filter(|file| !is_synced(&synced, &file.name, &file.version))
        {
            Some(file) if installed.iter().any(|(name, _)| *name == file.name) => {
                plan.old_versions.push(file);
            }
            Some(file) => plan.removed_apps.push(file),
            None => plan.left_alone.push(LeftAlone {
                file_name: file_name.to_string(),
                because: LeftBecause::LoneSignature,
            }),
        }
    }
    plan.left_alone
        .sort_by(|a, b| a.file_name.cmp(&b.file_name));

    for ((name, _), mut files) in groups {
        let mine: Vec<&str> = installed
            .iter()
            .filter(|(installed, _)| *installed == name)
            .map(|(_, version)| version.as_str())
            .collect();
        if mine.is_empty() {
            files.retain(|file| !is_synced(&synced, &name, &file.version));
            plan.removed_apps.extend(files);
        } else {
            let mut older = older_than_kept(files, &mine, keep);
            older.retain(|file| !is_synced(&synced, &name, &file.version));
            plan.old_versions.extend(older);
        }
    }
    for list in [&mut plan.old_versions, &mut plan.removed_apps] {
        list.sort_by(|a, b| a.package.file_name.cmp(&b.package.file_name));
    }
    plan
}

/// The entry for a `.sig` with no package file beside it, if its version is one that would be removed: not installed,
/// and for an installed package older than `keep` versions that are there. `None`: it stays. A package file that is
/// still being downloaded, or anything else under its name, keeps it too.
fn lone_signature(
    file_name: &str,
    entry: &CacheEntry,
    by_name: &BTreeMap<&str, &CacheEntry>,
    installed: &[(String, String)],
    groups: &BTreeMap<(String, String), Vec<CacheFile>>,
    keep: KeepCount,
) -> Option<CacheFile> {
    let package = file_name.strip_suffix(".sig")?;
    let part = format!("{package}.part");
    if by_name.contains_key(package) || by_name.contains_key(part.as_str()) {
        return None;
    }
    let parsed = parse_cache_name(package).ok()?;
    let mine: Vec<&str> = installed
        .iter()
        .filter(|(name, _)| *name == parsed.name)
        .map(|(_, version)| version.as_str())
        .collect();
    if !mine.is_empty() {
        if mine
            .iter()
            .any(|version| is_that_version(&parsed.version, version))
        {
            return None;
        }
        let mut newer: Vec<&str> = Vec::new();
        let group = groups.get(&(parsed.name.clone(), parsed.arch.clone()));
        for file in group.into_iter().flatten() {
            let version = file.version.as_str();
            if vercmp(version, &parsed.version) == Ordering::Greater
                && !newer
                    .iter()
                    .any(|seen| vercmp(seen, version) == Ordering::Equal)
            {
                newer.push(version);
            }
        }
        if newer.len() < usize::from(keep.get()) {
            return None;
        }
    }
    Some(CacheFile {
        name: parsed.name,
        version: parsed.version,
        arch: parsed.arch,
        package: CachedFile {
            file_name: package.to_string(),
            bytes: 0,
            disk_bytes: 0,
        },
        signature: Some(cached(entry)),
        lone_signature: true,
    })
}

/// Whether the sync databases name this version of the package (`CleanMethod = KeepCurrent`).
fn is_synced(synced: &BTreeMap<&str, Vec<&str>>, name: &str, version: &str) -> bool {
    synced.get(name).is_some_and(|versions| {
        versions
            .iter()
            .any(|current| is_that_version(version, current))
    })
}

fn cached(entry: &CacheEntry) -> CachedFile {
    CachedFile {
        file_name: entry.file_name.clone(),
        bytes: entry.bytes,
        disk_bytes: entry.disk_bytes,
    }
}

/// Whether a file's version is `version`, as a repository may spell it in a file name: some write the epoch's `:` as
/// `.`. Only ever used to keep a file.
fn is_that_version(in_file_name: &str, version: &str) -> bool {
    vercmp(in_file_name, version) == Ordering::Equal
        || version
            .split_once(':')
            .is_some_and(|(epoch, rest)| in_file_name == format!("{epoch}.{rest}"))
}

/// The files of one installed package and arch that are neither among the newest `keep` versions nor an installed
/// version.
fn older_than_kept(files: Vec<CacheFile>, installed: &[&str], keep: KeepCount) -> Vec<CacheFile> {
    let same = |a: &str, b: &str| vercmp(a, b) == Ordering::Equal;
    let mut older: Vec<CacheFile> = files;
    // Picked one by one, not sorted: `vercmp` is no total order, and a sort may panic on that.
    for _ in 0..keep.get() {
        let Some(newest) = older
            .iter()
            .map(|file| file.version.clone())
            .max_by(|a, b| vercmp(a, b))
        else {
            break;
        };
        older.retain(|file| !same(&file.version, &newest));
    }
    older.retain(|file| {
        !installed
            .iter()
            .any(|version| is_that_version(&file.version, version))
    });
    older
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRATCH: &str = include_str!("../../../tests/fixtures/cleaner/paccache-scratch.txt");
    const LISTING: &str = include_str!("../../../tests/fixtures/cleaner/pacman-cache-listing.txt");

    fn entry(file_name: &str, kind: EntryKind) -> CacheEntry {
        CacheEntry {
            file_name: file_name.to_string(),
            kind,
            bytes: 10,
            disk_bytes: 4096,
        }
    }

    fn files(names: &[&str]) -> Vec<CacheEntry> {
        names
            .iter()
            .map(|name| entry(name, EntryKind::File))
            .collect()
    }

    /// The scratch folder's `ls -F`: `/` marks a folder, `@` a link.
    fn scratch() -> Vec<CacheEntry> {
        SCRATCH
            .lines()
            .skip_while(|line| *line != "--- the folder (ls -F)")
            .skip(1)
            .take_while(|line| !line.starts_with("---"))
            .map(
                |line| match (line.strip_suffix('/'), line.strip_suffix('@')) {
                    (Some(name), _) => entry(name, EntryKind::Folder),
                    (_, Some(name)) => entry(name, EntryKind::Link),
                    _ => entry(line, EntryKind::File),
                },
            )
            .collect()
    }

    fn installed(packages: &[(&str, &str)]) -> Vec<(String, String)> {
        packages
            .iter()
            .map(|(name, version)| (name.to_string(), version.to_string()))
            .collect()
    }

    /// Every scratch package installed, at a version that isn't cached, except `tidewise-inst`: what `paccache -k`
    /// does, which looks at no installed version.
    fn all_installed() -> Vec<(String, String)> {
        installed(&[
            ("tidewise-bar", "0-1"),
            ("tidewise-dir", "0-1"),
            ("tidewise-ep", "0-1"),
            ("tidewise-foo", "0-1"),
            ("tidewise-link", "0-1"),
            ("tidewise-inst", "2.25-1"),
        ])
    }

    /// The package and signature names of a list, without `tidewise-` and `.pkg.tar.zst`.
    fn short(list: &[CacheFile]) -> Vec<String> {
        list.iter()
            .flat_map(|file| [Some(&file.package), file.signature.as_ref()])
            .flatten()
            .map(|file| {
                file.file_name
                    .trim_start_matches("tidewise-")
                    .replace(".pkg.tar.zst", "")
            })
            .collect()
    }

    fn keep(count: u8) -> KeepCount {
        KeepCount::new(count).unwrap()
    }

    const BOTH: Ticked = Ticked {
        old_versions: true,
        removed_apps: true,
    };

    /// `count` cached files of apps that are not installed, in name order.
    fn removed(count: usize) -> Vec<CacheEntry> {
        (0..count)
            .map(|i| {
                let name = format!("tidewise-gone{i:05}-1-1-any.pkg.tar.zst");
                entry(&name, EntryKind::File)
            })
            .collect()
    }

    fn clean(
        folders: &[&[CacheEntry]],
        installed: &[(String, String)],
        ticked: Ticked,
    ) -> CleanPlan {
        plan_clean(folders, installed, &[], keep(1), ticked)
    }

    #[test]
    fn a_clean_names_every_folders_files_once_and_says_where_they_are() {
        let first = files(&["a-1-1-any.pkg.tar.zst", "a-2-1-any.pkg.tar.zst"]);
        let second = files(&["a-1-1-any.pkg.tar.zst", "gone-1-1-any.pkg.tar.zst"]);
        let apps = installed(&[("a", "3-1")]);
        let plan = clean(&[&first, &second], &apps, BOTH);
        // Each folder keeps its own newest, so `a-1` goes from the first and stays in the second.
        assert_eq!(names(&plan.old_versions), ["a-1-1-any.pkg.tar.zst"]);
        assert_eq!(names(&plan.removed_apps), ["gone-1-1-any.pkg.tar.zst"]);
        assert_eq!(plan.waiting, 0);
        let per_folder: Vec<(usize, usize)> = plan
            .folders
            .iter()
            .map(|folder| (folder.old_versions.len(), folder.removed_apps.len()))
            .collect();
        assert_eq!(per_folder, [(1, 0), (0, 1)]);
    }

    fn names(set: &BTreeSet<String>) -> Vec<&str> {
        set.iter().map(String::as_str).collect()
    }

    #[test]
    fn at_most_five_thousand_names_go_and_the_rest_wait() {
        let whole = removed(MAX_CLEAN_FILES);
        let plan = clean(&[&whole], &[], BOTH);
        assert_eq!(
            (plan.removed_apps.len(), plan.waiting),
            (MAX_CLEAN_FILES, 0)
        );

        let over = removed(MAX_CLEAN_FILES + 1);
        let plan = clean(&[&over], &[], BOTH);
        assert_eq!(
            (plan.removed_apps.len(), plan.waiting),
            (MAX_CLEAN_FILES, 1)
        );
        assert!(
            !plan
                .removed_apps
                .contains("tidewise-gone05000-1-1-any.pkg.tar.zst")
        );
        assert_eq!(plan.folders[0].removed_apps.len(), MAX_CLEAN_FILES);
    }

    #[test]
    fn old_versions_come_before_removed_apps_and_then_names_in_byte_order() {
        let folder = files(&[
            "Zed-1-1-any.pkg.tar.zst",
            "abc-1-1-any.pkg.tar.zst",
            "zz-1-1-any.pkg.tar.zst",
            "zz-2-1-any.pkg.tar.zst",
        ]);
        let apps = installed(&[("zz", "2-1")]);
        let within = |cap| plan_clean_within(&[&folder], &apps, &[], keep(1), BOTH, cap);
        let one = within(1);
        assert_eq!(names(&one.old_versions), ["zz-1-1-any.pkg.tar.zst"]);
        assert_eq!((one.removed_apps.len(), one.waiting), (0, 2));
        // `Z` sorts before `a` as bytes.
        let two = within(2);
        assert_eq!(names(&two.removed_apps), ["Zed-1-1-any.pkg.tar.zst"]);
        assert_eq!(two.waiting, 1);
    }

    #[test]
    fn an_unticked_group_is_not_planned_and_takes_no_room() {
        let folder = files(&[
            "gone-1-1-any.pkg.tar.zst",
            "zz-1-1-any.pkg.tar.zst",
            "zz-2-1-any.pkg.tar.zst",
        ]);
        let apps = installed(&[("zz", "2-1")]);
        let only_removed = Ticked {
            old_versions: false,
            removed_apps: true,
        };
        let plan = plan_clean_within(&[&folder], &apps, &[], keep(1), only_removed, 1);
        assert!(plan.old_versions.is_empty());
        assert_eq!(plan.folders[0].old_versions, []);
        assert_eq!(names(&plan.removed_apps), ["gone-1-1-any.pkg.tar.zst"]);
        assert_eq!(plan.waiting, 0);
    }

    #[test]
    fn only_one_to_three_can_be_kept() {
        assert_eq!(KeepCount::new(0), None);
        assert_eq!(KeepCount::new(4), None);
        assert_eq!(KeepCount::new(1).map(KeepCount::get), Some(1));
        assert_eq!(KeepCount::default().get(), 3);
    }

    /// `paccache -k3` picked foo 1.0 and 1.1 (it counted the `.part`) and the installed version of `inst`.
    #[test]
    fn keeping_three_takes_less_than_paccache_did() {
        let plan = plan_keep(&scratch(), &all_installed(), &[], keep(3));
        assert_eq!(
            short(&plan.old_versions),
            ["foo-1.0-1-x86_64", "foo-1.0-1-x86_64.sig"]
        );
        assert_eq!(plan.removed_apps, []);
    }

    /// `paccache -k1` also picked the only complete `bar` (a newer `.part`), the folder named like a package, the
    /// link and the installed version.
    #[test]
    fn keeping_one_spares_the_installed_version_the_only_complete_one_folders_and_links() {
        let plan = plan_keep(&scratch(), &all_installed(), &[], keep(1));
        assert_eq!(
            short(&plan.old_versions),
            [
                "ep-9.0-1-any",
                "ep-9.0-1-any.sig",
                "ep-9.0-2-any",
                "ep-9.0-2-any.sig",
                "foo-1.0-1-x86_64",
                "foo-1.0-1-x86_64.sig",
                "foo-1.1-1-x86_64",
                "foo-1.1-1-x86_64.sig",
                "foo-1.2-1-x86_64",
                "foo-1.2-1-x86_64.sig",
                "inst-2.26-1-x86_64",
                "inst-2.26-1-x86_64.sig",
                "inst-2.27-1-x86_64",
                "inst-2.27-1-x86_64.sig",
            ]
        );
    }

    #[test]
    fn what_is_not_installed_is_listed_whole_as_removed_apps() {
        let plan = plan_keep(
            &scratch(),
            &installed(&[("tidewise-inst", "2.25-1")]),
            &[],
            keep(3),
        );
        assert_eq!(plan.old_versions, []);
        assert_eq!(
            short(&plan.removed_apps),
            [
                "bar-1.0-1-x86_64",
                "bar-1.0-1-x86_64.sig",
                "dir-2.0-1-any",
                "ep-1:1.0-1-any",
                "ep-1:1.0-1-any.sig",
                "ep-9.0-1-any",
                "ep-9.0-1-any.sig",
                "ep-9.0-2-any",
                "ep-9.0-2-any.sig",
                "foo-1.0-1-x86_64",
                "foo-1.0-1-x86_64.sig",
                "foo-1.1-1-x86_64",
                "foo-1.1-1-x86_64.sig",
                "foo-1.2-1-x86_64",
                "foo-1.2-1-x86_64.sig",
                "foo-1.3-1-x86_64",
                "foo-1.3-1-x86_64.sig",
                "link-2.0-1-any",
            ]
        );
    }

    #[test]
    fn everything_that_cannot_be_listed_says_why() {
        let plan = plan_keep(&scratch(), &all_installed(), &[], keep(1));
        let left: Vec<_> = plan
            .left_alone
            .iter()
            .map(|left| (left.file_name.as_str(), left.because))
            .collect();
        assert_eq!(
            left,
            [
                (
                    "download-AAAAAA",
                    LeftBecause::NotAPackage(NotAPackage::DownloadFolder)
                ),
                (
                    "tidewise-bar-2.0-1-x86_64.pkg.tar.zst.part",
                    LeftBecause::NotAPackage(NotAPackage::Partial)
                ),
                (
                    "tidewise-dir-1.0-1-any.pkg.tar.zst",
                    LeftBecause::NotAFile(EntryKind::Folder)
                ),
                (
                    "tidewise-foo-1.4-1-x86_64.pkg.tar.zst.part",
                    LeftBecause::NotAPackage(NotAPackage::Partial)
                ),
                (
                    "tidewise-link-1.0-1-any.pkg.tar.zst",
                    LeftBecause::NotAFile(EntryKind::Link)
                ),
            ]
        );
    }

    /// A downgrade: the installed version is older than everything cached, and still stays.
    #[test]
    fn the_installed_version_is_kept_on_top_of_the_newest() {
        let cache = files(&[
            "a-1-1-any.pkg.tar.zst",
            "a-2-1-any.pkg.tar.zst",
            "a-3-1-any.pkg.tar.zst",
        ]);
        let plan = plan_keep(&cache, &installed(&[("a", "1-1")]), &[], keep(1));
        assert_eq!(short(&plan.old_versions), ["a-2-1-any"]);
    }

    /// Review 8.1 R-03: some repositories name a file with `.` where the version has the epoch's `:`.
    #[test]
    fn a_file_that_writes_the_epoch_with_a_dot_is_the_installed_version_and_stays() {
        let cache = files(&[
            "a-1.1.0-1-any.pkg.tar.zst",
            "a-1.2.0-1-any.pkg.tar.zst",
            "a-2.1.0-1-any.pkg.tar.zst",
        ]);
        // Installed after a downgrade: not the newest, so only its version keeps it.
        let plan = plan_keep(&cache, &installed(&[("a", "1:1.0-1")]), &[], keep(1));
        assert_eq!(short(&plan.old_versions), ["a-1.2.0-1-any"]);
    }

    fn lone(list: &[CacheFile]) -> Vec<(&str, bool)> {
        list.iter()
            .map(|file| (file.package.file_name.as_str(), file.lone_signature))
            .collect()
    }

    /// Review 8.1 R-04: a clean that stops between a package and its `.sig` leaves the `.sig`, and no later plan saw it.
    #[test]
    fn a_signature_left_behind_is_offered_with_the_group_its_package_was_in() {
        let cache = files(&[
            "a-1-1-any.pkg.tar.zst.sig",
            "a-2-1-any.pkg.tar.zst",
            "a-3-1-any.pkg.tar.zst",
            "b-1-1-any.pkg.tar.zst.sig",
        ]);
        let plan = plan_keep(&cache, &installed(&[("a", "3-1")]), &[], keep(2));
        assert_eq!(lone(&plan.old_versions), [("a-1-1-any.pkg.tar.zst", true)]);
        let first = &plan.old_versions[0];
        assert_eq!(
            first.signature.as_ref().map(|s| s.file_name.as_str()),
            Some("a-1-1-any.pkg.tar.zst.sig")
        );
        assert_eq!((first.package.bytes, first.package.disk_bytes), (0, 0));
        assert_eq!(lone(&plan.removed_apps), [("b-1-1-any.pkg.tar.zst", true)]);
        assert_eq!(plan.left_alone, []);
    }

    /// Never the signature of a version that stays: installed, among the newest, being downloaded, or with something
    /// else under its package's name.
    #[test]
    fn a_signature_of_a_version_that_stays_is_left_alone() {
        let mut cache = files(&[
            // Installed.
            "a-1-1-any.pkg.tar.zst.sig",
            // Newer than every package file that is there.
            "a-9-1-any.pkg.tar.zst.sig",
            // Only one newer version: among the newest two.
            "a-4-1-any.pkg.tar.zst.sig",
            "a-3-1-any.pkg.tar.zst",
            "a-5-1-any.pkg.tar.zst",
            // Its package is still arriving.
            "b-1-1-any.pkg.tar.zst.sig",
            "b-1-1-any.pkg.tar.zst.part",
            "c-1-1-any.pkg.tar.zst.sig",
        ]);
        cache.push(entry("c-1-1-any.pkg.tar.zst", EntryKind::Link));
        let plan = plan_keep(&cache, &installed(&[("a", "1-1")]), &[], keep(2));
        assert_eq!(plan.old_versions, []);
        assert_eq!(plan.removed_apps, []);
        let lone_left = plan
            .left_alone
            .iter()
            .filter(|left| left.because == LeftBecause::LoneSignature)
            .count();
        assert_eq!(lone_left, 5);
    }

    /// Review 8.1 R-01: with `KeepCurrent`, what a sync database names stays, installed here or not.
    #[test]
    fn a_version_the_sync_databases_name_stays() {
        let cache = files(&[
            "a-1-1-any.pkg.tar.zst",
            "a-2-1-any.pkg.tar.zst",
            "a-3-1-any.pkg.tar.zst",
            "b-1.2.0-1-any.pkg.tar.zst",
            "b-9-1-any.pkg.tar.zst",
            "c-1-1-any.pkg.tar.zst.sig",
            "d-1-1-any.pkg.tar.zst.sig",
        ]);
        let current = installed(&[("a", "1-1"), ("b", "1:2.0-1"), ("c", "1-1")]);
        let plan = plan_keep(&cache, &installed(&[("a", "3-1")]), &current, keep(1));
        // `a 1` is kept for the database, `a 2` is in neither; `b` is not installed and keeps only the current one.
        assert_eq!(short(&plan.old_versions), ["a-2-1-any"]);
        assert_eq!(
            short(&plan.removed_apps),
            ["b-9-1-any", "d-1-1-any", "d-1-1-any.sig"]
        );
    }

    #[test]
    fn one_version_in_two_compressions_counts_once() {
        let cache = files(&[
            "a-1-1-any.pkg.tar.xz",
            "a-1-1-any.pkg.tar.zst",
            "a-2-1-any.pkg.tar.zst",
            "a-3-1-any.pkg.tar.xz",
            "a-3-1-any.pkg.tar.zst",
        ]);
        let plan = plan_keep(&cache, &installed(&[("a", "3-1")]), &[], keep(2));
        assert_eq!(
            short(&plan.old_versions),
            ["a-1-1-any.pkg.tar.xz", "a-1-1-any"]
        );
    }

    /// Each architecture is its own group, as for paccache.
    #[test]
    fn architectures_are_counted_apart() {
        let cache = files(&[
            "a-1-1-any.pkg.tar.zst",
            "a-2-1-x86_64.pkg.tar.zst",
            "a-3-1-x86_64.pkg.tar.zst",
        ]);
        let plan = plan_keep(&cache, &installed(&[("a", "3-1")]), &[], keep(1));
        assert_eq!(short(&plan.old_versions), ["a-2-1-x86_64"]);
    }

    #[test]
    fn a_signature_goes_only_with_its_package() {
        let cache = vec![
            entry("a-1-1-any.pkg.tar.zst.sig", EntryKind::File),
            entry("b-1-1-any.pkg.tar.zst", EntryKind::File),
            entry("b-1-1-any.pkg.tar.zst.sig", EntryKind::Link),
            entry("c-1-1-any.pkg.tar.zst", EntryKind::Link),
            entry("c-1-1-any.pkg.tar.zst.sig", EntryKind::File),
        ];
        let plan = plan_keep(&cache, &[], &[], keep(3));
        // `a` has only its signature left, and `a` is not installed, so it goes with the removed apps.
        assert_eq!(
            short(&plan.removed_apps),
            ["a-1-1-any", "a-1-1-any.sig", "b-1-1-any"]
        );
        let left: Vec<_> = plan.left_alone.iter().map(|left| left.because).collect();
        assert_eq!(
            left,
            [
                LeftBecause::NotAFile(EntryKind::Link),
                LeftBecause::NotAFile(EntryKind::Link),
                LeftBecause::LoneSignature,
            ]
        );
    }

    #[test]
    fn a_listed_file_carries_its_parts_and_sizes() {
        // The listing's lines are `type mode owner:group size name`.
        let cache: Vec<CacheEntry> = LISTING
            .lines()
            .filter_map(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                let kind = match *words.first()? {
                    "f" => EntryKind::File,
                    "d" => EntryKind::Folder,
                    _ => return None,
                };
                let bytes = words.get(3)?.parse().ok()?;
                Some(CacheEntry {
                    file_name: words.get(4)?.to_string(),
                    kind,
                    bytes,
                    disk_bytes: bytes,
                })
            })
            .collect();
        let have = installed(&[("tidewise-alpha", "1.4.1-1"), ("tidewise-beta", "2:9.1-3")]);
        let plan = plan_keep(&cache, &have, &[], keep(1));
        assert_eq!(
            plan.old_versions,
            [CacheFile {
                name: "tidewise-alpha".to_string(),
                version: "1.4.0-1".to_string(),
                arch: "x86_64".to_string(),
                package: CachedFile {
                    file_name: "tidewise-alpha-1.4.0-1-x86_64.pkg.tar.zst".to_string(),
                    bytes: 1_482_210,
                    disk_bytes: 1_482_210,
                },
                signature: Some(CachedFile {
                    file_name: "tidewise-alpha-1.4.0-1-x86_64.pkg.tar.zst.sig".to_string(),
                    bytes: 310,
                    disk_bytes: 310,
                }),
                lone_signature: false,
            }]
        );
        assert_eq!(
            short(&plan.removed_apps),
            ["gone-debug-3.0-1-x86_64", "gone-debug-3.0-1-x86_64.sig"]
        );
    }
}
