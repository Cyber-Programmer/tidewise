//! Looks at a package cache folder (WBS 8.1, decision 0022). Read-only, never follows a link.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::{CacheEntry, ParseError};

/// What an entry is, as `lstat` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
    Link,
    /// A socket, a pipe, a device, or a name that is not UTF-8.
    Other,
}

/// Why a cache folder is not looked into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheRefusal {
    /// The `CacheDir` itself is a link: pacman would follow it and clean whatever it points at.
    IsALink,
    NotAFolder,
    /// Not the owner's, or group or others can write to it.
    NotRootsAlone,
    /// It holds a package repository's database.
    HoldsRepository,
    Unreadable(io::ErrorKind),
}

/// Whether the folder holds a package repository's database, so that "not installed here" says nothing about its files
/// (review 8.1 R-01). `repo-add(8)` accepts `.db.tar` alone or with a compression suffix, and keeps `NAME.db` beside it
/// (usually a link; a copy of the repository can make it a file). `.db.tar.` also matches its `.old` and `.lck` files.
/// Only regular files count.
pub fn holds_repository(entries: &[CacheEntry]) -> bool {
    entries.iter().any(|entry| {
        let name = entry.file_name.as_str();
        entry.kind == EntryKind::File
            && (name.ends_with(".db") || name.ends_with(".db.tar") || name.contains(".db.tar."))
    })
}

/// Write permission for the group and for others.
const OTHERS_CAN_WRITE: u32 = 0o022;

/// The entries of one cache folder, each looked at without following links.
///
/// The folder must be one the helper will clean (review 8.1 R-07): no link anywhere on the way to it, `owner`'s (root,
/// outside the tests) and nobody else may write to it. Otherwise the app's list would not be the helper's.
pub fn read_cache_dir(folder: &Path, owner: u32) -> Result<Vec<CacheEntry>, CacheRefusal> {
    let unreadable = |error: io::Error| CacheRefusal::Unreadable(error.kind());
    // Without its trailing slash: `lstat` of `link/` looks at what the link points at.
    let folder: PathBuf = folder.components().collect();
    let found = fs::symlink_metadata(&folder).map_err(unreadable)?;
    let kind = found.file_type();
    if kind.is_symlink() {
        return Err(CacheRefusal::IsALink);
    }
    if !kind.is_dir() {
        return Err(CacheRefusal::NotAFolder);
    }
    // A link among the folders above it: the resolved path is then another one.
    if fs::canonicalize(&folder).map_err(unreadable)? != folder {
        return Err(CacheRefusal::IsALink);
    }
    if found.uid() != owner || found.mode() & OTHERS_CAN_WRITE != 0 {
        return Err(CacheRefusal::NotRootsAlone);
    }

    let mut entries = Vec::new();
    for found in fs::read_dir(&folder).map_err(unreadable)? {
        let found = found.map_err(unreadable)?;
        // `DirEntry::metadata` does not follow links. An entry gone since the listing is simply not there.
        let Ok(metadata) = found.metadata() else {
            continue;
        };
        let kind = metadata.file_type();
        entries.push(CacheEntry {
            // A name that is not UTF-8 gets replacement characters, which no package name allows.
            file_name: found.file_name().to_string_lossy().into_owned(),
            kind: if kind.is_file() {
                EntryKind::File
            } else if kind.is_dir() {
                EntryKind::Folder
            } else if kind.is_symlink() {
                EntryKind::Link
            } else {
                EntryKind::Other
            },
            bytes: metadata.len(),
            disk_bytes: metadata.blocks().saturating_mul(512),
        });
    }
    if holds_repository(&entries) {
        return Err(CacheRefusal::HoldsRepository);
    }
    Ok(entries)
}

/// Most cache folders taken from `pacman-conf CacheDir`, and the longest path, in bytes. The same limits as the
/// helper's reading of it (`downloads.rs`).
const MAX_CACHE_FOLDERS: usize = 16;
const MAX_FOLDER_BYTES: usize = 4096;

/// Reads the output of `LC_ALL=C pacman-conf CacheDir`: one plain absolute path a line.
pub fn parse_cache_dirs(text: &str) -> Result<Vec<PathBuf>, ParseError> {
    let bad = |index: usize, line: &str| ParseError::BadConfigLine {
        what: "CacheDir",
        line_number: index + 1,
        line: line.to_string(),
    };
    let mut folders = Vec::new();
    for (index, line) in text
        .strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .enumerate()
    {
        let path = Path::new(line);
        let plain = path.is_absolute()
            && line.len() <= MAX_FOLDER_BYTES
            && !line.chars().any(char::is_control)
            && !path.components().any(|part| part == Component::ParentDir);
        if !plain || folders.len() >= MAX_CACHE_FOLDERS {
            return Err(bad(index, line));
        }
        folders.push(path.to_path_buf());
    }
    Ok(folders)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::testing::TempDir;

    const CACHEDIR: &str = include_str!("../../../tests/fixtures/pacman/pacman-conf-cachedir.txt");

    /// Read-only, on this machine's own cache: what the Cleaner would offer, as numbers only.
    #[test]
    #[ignore = "reads the real package cache; run with: cargo test -p tidewise-pacman real_cache -- --ignored --nocapture"]
    fn real_cache_is_read_and_planned() {
        let installed: Vec<(String, String)> = crate::installed_packages()
            .unwrap()
            .into_iter()
            .map(|package| (package.name, package.version))
            .collect();
        for folder in crate::cache_dirs().unwrap() {
            let started = std::time::Instant::now();
            let entries = read_cache_dir(&folder, 0).unwrap();
            let read = started.elapsed();
            let plan = crate::plan_keep(&entries, &installed, &[], crate::KeepCount::default());
            println!(
                "{} entries, read in {read:?}, planned in {:?}",
                entries.len(),
                started.elapsed() - read
            );
            for (name, list) in [
                ("old versions", &plan.old_versions),
                ("removed apps", &plan.removed_apps),
            ] {
                let bytes: u64 = list
                    .iter()
                    .flat_map(|file| [Some(&file.package), file.signature.as_ref()])
                    .flatten()
                    .map(|file| file.disk_bytes)
                    .sum();
                println!("{name}: {} packages, {} MB", list.len(), bytes / 1_000_000);
            }
            println!("left alone: {}", plan.left_alone.len());
        }
    }

    #[test]
    fn pacman_confs_cache_folders_are_read() {
        assert_eq!(
            parse_cache_dirs(CACHEDIR).unwrap(),
            [PathBuf::from("/var/cache/pacman/pkg/")]
        );
        assert_eq!(
            parse_cache_dirs("/a\n/b c/\n").unwrap(),
            [PathBuf::from("/a"), PathBuf::from("/b c/")]
        );
    }

    #[test]
    fn a_line_that_is_no_plain_absolute_path_is_refused() {
        for text in [
            "",
            "\n",
            "relative/pkg\n",
            "/a/../etc\n",
            "/a\tb\n",
            "/a\n\n/b\n",
            "/a\nrelative\n",
        ] {
            assert!(parse_cache_dirs(text).is_err(), "{text:?}");
        }
        assert!(parse_cache_dirs(&"/a\n".repeat(17)).is_err());
        assert!(parse_cache_dirs(&format!("/{}\n", "a".repeat(4096))).is_err());
    }

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn entries(folder: &Path) -> Vec<CacheEntry> {
        let mut entries = read_cache_dir(folder, me()).unwrap();
        entries.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        entries
    }

    #[test]
    fn entries_are_looked_at_without_following_links() {
        let folder = TempDir::new("cache");
        let outside = TempDir::new("outside");
        let target = outside.path().join("target");
        fs::write(&target, vec![0; 5000]).unwrap();
        fs::write(folder.path().join("a-1-1-any.pkg.tar.zst"), b"123").unwrap();
        fs::create_dir(folder.path().join("download-AbCd12")).unwrap();
        symlink(&target, folder.path().join("link")).unwrap();

        let seen: Vec<_> = entries(folder.path())
            .into_iter()
            .map(|entry| (entry.file_name, entry.kind))
            .collect();
        assert_eq!(
            seen,
            [
                ("a-1-1-any.pkg.tar.zst".to_string(), EntryKind::File),
                ("download-AbCd12".to_string(), EntryKind::Folder),
                ("link".to_string(), EntryKind::Link),
            ]
        );
        let found = entries(folder.path());
        assert_eq!(found[0].bytes, 3);
        assert!(found[0].disk_bytes >= 3);
        // The link's own size, not the 5000 bytes it points at.
        assert_eq!(found[2].bytes, target.as_os_str().len() as u64);
    }

    #[test]
    fn a_cache_folder_that_is_a_link_is_refused_with_or_without_a_slash() {
        let real = TempDir::new("real");
        let holder = TempDir::new("holder");
        let link = holder.path().join("pkg");
        symlink(real.path(), &link).unwrap();
        assert_eq!(read_cache_dir(&link, me()), Err(CacheRefusal::IsALink));
        // `lstat` of `link/` follows the link, so the slash has to go first.
        let slashed = PathBuf::from(format!("{}/", link.display()));
        assert_eq!(read_cache_dir(&slashed, me()), Err(CacheRefusal::IsALink));
    }

    #[test]
    fn a_file_or_nothing_is_no_cache_folder() {
        let folder = TempDir::new("none");
        let file = folder.path().join("pkg");
        fs::write(&file, b"").unwrap();
        assert_eq!(read_cache_dir(&file, me()), Err(CacheRefusal::NotAFolder));
        assert_eq!(
            read_cache_dir(&folder.path().join("missing"), me()),
            Err(CacheRefusal::Unreadable(io::ErrorKind::NotFound))
        );
    }

    /// Review 8.1 R-07: the app leaves out the same folders the helper does, or its list would be refused.
    #[test]
    fn a_folder_under_a_link_is_refused() {
        let real = TempDir::new("real-parent");
        fs::create_dir(real.path().join("pkg")).unwrap();
        let holder = TempDir::new("holder-parent");
        let link = holder.path().join("cache");
        symlink(real.path(), &link).unwrap();
        assert_eq!(
            read_cache_dir(&link.join("pkg"), me()),
            Err(CacheRefusal::IsALink)
        );
    }

    #[test]
    fn a_folder_of_someone_else_or_one_others_can_write_to_is_refused() {
        let folder = TempDir::new("cache-mode");
        let set = |mode| {
            fs::set_permissions(folder.path(), fs::Permissions::from_mode(mode)).unwrap();
        };
        set(0o755);
        assert_eq!(read_cache_dir(folder.path(), me()), Ok(Vec::new()));
        assert_eq!(
            read_cache_dir(folder.path(), me() + 1),
            Err(CacheRefusal::NotRootsAlone)
        );
        for mode in [0o775, 0o757, 0o1777] {
            set(mode);
            assert_eq!(
                read_cache_dir(folder.path(), me()),
                Err(CacheRefusal::NotRootsAlone),
                "{mode:o}"
            );
        }
    }

    fn named(file_name: &str, kind: EntryKind) -> CacheEntry {
        CacheEntry {
            file_name: file_name.to_string(),
            kind,
            bytes: 1,
            disk_bytes: 512,
        }
    }

    /// Review 8.1 R-01: what `repo-add` calls a database, and only as a regular file.
    #[test]
    fn a_repository_database_is_a_regular_file_named_like_one() {
        let package = named("a-1-1-any.pkg.tar.zst", EntryKind::File);
        for name in [
            "repo.db",
            "repo.db.tar",
            "repo.db.tar.gz",
            "repo.db.tar.zst",
            "repo.db.tar.xz.old",
        ] {
            let found = [package.clone(), named(name, EntryKind::File)];
            assert!(holds_repository(&found), "{name}");
        }
        for name in [
            "db",
            "repo.dbx",
            "repo.db.sig",
            "repo.files.tar.gz",
            "a.db-1-1-any.pkg.tar.zst",
        ] {
            let found = [package.clone(), named(name, EntryKind::File)];
            assert!(!holds_repository(&found), "{name}");
        }
        // pacman does not read a folder as a database, and `repo.db` alone as a link names a file elsewhere.
        for kind in [EntryKind::Folder, EntryKind::Link, EntryKind::Other] {
            assert!(!holds_repository(&[named("repo.db", kind)]), "{kind:?}");
        }
    }

    #[test]
    fn a_folder_that_holds_a_repository_is_refused() {
        let folder = TempDir::new("cache-repo");
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(folder.path().join("repo.db.tar.gz"), b"x").unwrap();
        assert_eq!(
            read_cache_dir(folder.path(), me()),
            Err(CacheRefusal::HoldsRepository)
        );
    }
}
