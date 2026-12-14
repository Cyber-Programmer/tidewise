//! Which cached package files the Cleaner may offer to remove (WBS 8.1, decision 0022). Pure: a folder's entries, the
//! installed packages and N go in; two lists come out. The helper will compute the same lists again as root.
//!
//! One cache folder per call: with several `CacheDir`s each keeps its own N, so never fewer are kept than asked.

use crate::{EntryKind, NotAPackage};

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

/// Sorts a cache folder's entries into the two lists. `installed` is (name, version) pairs.
pub fn plan_keep(
    _entries: &[CacheEntry],
    _installed: &[(String, String)],
    _keep: KeepCount,
) -> KeepPlan {
    KeepPlan::default()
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
        let plan = plan_keep(&scratch(), &all_installed(), keep(3));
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
        let plan = plan_keep(&scratch(), &all_installed(), keep(1));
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
        let plan = plan_keep(&scratch(), &all_installed(), keep(1));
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
        let plan = plan_keep(&cache, &installed(&[("a", "1-1")]), keep(1));
        assert_eq!(short(&plan.old_versions), ["a-2-1-any"]);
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
        let plan = plan_keep(&cache, &installed(&[("a", "3-1")]), keep(2));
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
        let plan = plan_keep(&cache, &installed(&[("a", "3-1")]), keep(1));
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
        let plan = plan_keep(&cache, &[], keep(3));
        assert_eq!(short(&plan.removed_apps), ["b-1-1-any"]);
        let left: Vec<_> = plan.left_alone.iter().map(|left| left.because).collect();
        assert_eq!(
            left,
            [
                LeftBecause::LoneSignature,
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
        let plan = plan_keep(&cache, &have, keep(1));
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
            }]
        );
        assert_eq!(
            short(&plan.removed_apps),
            ["gone-debug-3.0-1-x86_64", "gone-debug-3.0-1-x86_64.sig"]
        );
    }
}
