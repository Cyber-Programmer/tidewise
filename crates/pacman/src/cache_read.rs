//! Looks at a package cache folder (WBS 8.1, decision 0022). Read-only, never follows a link.

use std::io;
use std::path::{Path, PathBuf};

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
    Unreadable(io::ErrorKind),
}

/// The entries of one cache folder, each looked at without following links.
pub fn read_cache_dir(_folder: &Path) -> Result<Vec<CacheEntry>, CacheRefusal> {
    Ok(Vec::new())
}

/// Reads the output of `LC_ALL=C pacman-conf CacheDir`: one plain absolute path a line.
pub(crate) fn parse_cache_dirs(_text: &str) -> Result<Vec<PathBuf>, ParseError> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::testing::TempDir;

    const CACHEDIR: &str = include_str!("../../../tests/fixtures/pacman/pacman-conf-cachedir.txt");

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

    fn entries(folder: &Path) -> Vec<CacheEntry> {
        let mut entries = read_cache_dir(folder).unwrap();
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
        assert_eq!(read_cache_dir(&link), Err(CacheRefusal::IsALink));
        // `lstat` of `link/` follows the link, so the slash has to go first.
        let slashed = PathBuf::from(format!("{}/", link.display()));
        assert_eq!(read_cache_dir(&slashed), Err(CacheRefusal::IsALink));
    }

    #[test]
    fn a_file_or_nothing_is_no_cache_folder() {
        let folder = TempDir::new("none");
        let file = folder.path().join("pkg");
        fs::write(&file, b"").unwrap();
        assert_eq!(read_cache_dir(&file), Err(CacheRefusal::NotAFolder));
        assert_eq!(
            read_cache_dir(&folder.path().join("missing")),
            Err(CacheRefusal::Unreadable(io::ErrorKind::NotFound))
        );
    }
}
