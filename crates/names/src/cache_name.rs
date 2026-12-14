//! What a file name in the package cache says (WBS 8.1, decision 0022): `<name>-<pkgver>-<pkgrel>-<arch>.pkg.tar[.ext]`
//! and its `.sig`. Pure: a name goes in; whether it is really a file is the planner's business.

use crate::{is_valid_package_name, is_version_text};

/// Most package files in one clean of the cache, both groups together: the request's cap and the planner's.
pub const MAX_CLEAN_FILES: usize = 5_000;

/// How the package is compressed (the ending `makepkg` gives it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Zst,
    Xz,
    Gz,
    Bz2,
    Lz4,
    Lzo,
    Lrz,
    Lz,
    Z,
}

/// The parts of a package file's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheName {
    pub name: String,
    /// `[epoch:]pkgver-pkgrel`, as pacman writes a version.
    pub version: String,
    pub arch: String,
    pub compression: Compression,
    /// A detached signature: the package's file name plus `.sig`.
    pub signature: bool,
}

/// Why a name is not a package file's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAPackage {
    /// An unfinished download (`.part`): never a version, never removed.
    Partial,
    /// pacman's download folder (`download-XXXXXX`).
    DownloadFolder,
    /// Not `<name>-<pkgver>-<pkgrel>-<arch>.pkg.tar…` at all.
    NotPackageShaped,
    /// Something after `.pkg.tar` that no compression uses.
    UnknownExtension,
    BadName,
    BadVersion,
    BadArch,
}

/// Reads one file name. Anything odd is refused, never cleaned.
pub fn parse_cache_name(file_name: &str) -> Result<CacheName, NotAPackage> {
    if file_name.ends_with(".part") {
        return Err(NotAPackage::Partial);
    }
    // `download-manager-1.0-1-any.pkg.tar.zst` is a package; `download-AbCd12` is not.
    if file_name.starts_with("download-") && !file_name.contains(MARKER) {
        return Err(NotAPackage::DownloadFolder);
    }
    let (file, signature) = match file_name.strip_suffix(".sig") {
        Some(file) => (file, true),
        None => (file_name, false),
    };
    let at = file.rfind(MARKER).ok_or(NotAPackage::NotPackageShaped)?;
    let (stem, ending) = file
        .split_at_checked(at)
        .ok_or(NotAPackage::NotPackageShaped)?;
    let compression = compression(ending.strip_prefix(MARKER).unwrap_or(ending))
        .ok_or(NotAPackage::UnknownExtension)?;

    // From the right: only the name may hold a `-`.
    let mut parts = stem.rsplitn(4, '-');
    let (Some(arch), Some(release), Some(pkgver), Some(name)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(NotAPackage::NotPackageShaped);
    };
    if !is_valid_package_name(name) {
        return Err(NotAPackage::BadName);
    }
    let version = format!("{pkgver}-{release}");
    if !is_version(pkgver, release) || !is_version_text(&version) {
        return Err(NotAPackage::BadVersion);
    }
    if arch.is_empty() || !arch.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(NotAPackage::BadArch);
    }
    Ok(CacheName {
        name: name.to_string(),
        version,
        arch: arch.to_string(),
        compression,
        signature,
    })
}

/// What every package file's name holds, before the compression.
const MARKER: &str = ".pkg.tar";

fn compression(ending: &str) -> Option<Compression> {
    Some(match ending {
        "" => Compression::None,
        ".zst" => Compression::Zst,
        ".xz" => Compression::Xz,
        ".gz" => Compression::Gz,
        ".bz2" => Compression::Bz2,
        ".lz4" => Compression::Lz4,
        ".lzo" => Compression::Lzo,
        ".lrz" => Compression::Lrz,
        ".lz" => Compression::Lz,
        ".Z" => Compression::Z,
        _ => return None,
    })
}

/// `pkgver` is not empty and has at most an epoch of digits before one `:`; `release` is not empty and has no `:`.
fn is_version(pkgver: &str, release: &str) -> bool {
    let upstream = match pkgver.split_once(':') {
        Some((epoch, upstream)) => {
            if epoch.is_empty() || !epoch.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            upstream
        }
        None => pkgver,
    };
    !upstream.is_empty() && !upstream.contains(':') && !release.is_empty() && !release.contains(':')
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = include_str!("../../../tests/fixtures/cleaner/pacman-cache-listing.txt");
    const SCRATCH: &str = include_str!("../../../tests/fixtures/cleaner/paccache-scratch.txt");

    fn parsed(file_name: &str) -> (String, String, String, Compression, bool) {
        let name = parse_cache_name(file_name).unwrap_or_else(|why| panic!("{file_name}: {why:?}"));
        (
            name.name,
            name.version,
            name.arch,
            name.compression,
            name.signature,
        )
    }

    fn package(
        name: &str,
        version: &str,
        arch: &str,
    ) -> (String, String, String, Compression, bool) {
        (
            name.to_string(),
            version.to_string(),
            arch.to_string(),
            Compression::Zst,
            false,
        )
    }

    #[test]
    fn a_package_name_splits_into_its_parts() {
        assert_eq!(
            parsed("tidewise-alpha-1.4.0-1-x86_64.pkg.tar.zst"),
            package("tidewise-alpha", "1.4.0-1", "x86_64")
        );
        assert_eq!(
            parsed("tidewise-beta-2:9.1-3-any.pkg.tar.zst"),
            package("tidewise-beta", "2:9.1-3", "any")
        );
        // A name that starts like pacman's download folders is still a package.
        assert_eq!(
            parsed("download-manager-1.0-1-any.pkg.tar.zst"),
            package("download-manager", "1.0-1", "any")
        );
    }

    #[test]
    fn every_compression_and_the_signature_are_told_apart() {
        for (ending, compression) in [
            ("", Compression::None),
            (".zst", Compression::Zst),
            (".xz", Compression::Xz),
            (".gz", Compression::Gz),
            (".bz2", Compression::Bz2),
            (".lz4", Compression::Lz4),
            (".lzo", Compression::Lzo),
            (".lrz", Compression::Lrz),
            (".lz", Compression::Lz),
            (".Z", Compression::Z),
        ] {
            let file = format!("a-1-1-any.pkg.tar{ending}");
            assert_eq!(parsed(&file).3, compression, "{file}");
            assert!(!parsed(&file).4);
            let signature = format!("{file}.sig");
            assert_eq!(parsed(&signature).3, compression, "{signature}");
            assert!(parsed(&signature).4);
        }
    }

    #[test]
    fn every_file_of_the_real_shapes_is_read_or_refused_for_a_reason() {
        // The listing's lines are `type mode owner:group size name`.
        for line in LISTING.lines().filter(|line| line.starts_with("f ")) {
            let file = line.split_whitespace().last().unwrap();
            parsed(file);
        }
        for line in LISTING.lines().filter(|line| line.starts_with("d ")) {
            let folder = line.split_whitespace().last().unwrap();
            let expected = match folder {
                "." => NotAPackage::NotPackageShaped,
                _ => NotAPackage::DownloadFolder,
            };
            assert_eq!(parse_cache_name(folder), Err(expected), "{folder}");
        }
        // The scratch folder's `ls -F` part: `/` marks a folder, `@` a link.
        let folder = SCRATCH
            .lines()
            .skip_while(|line| *line != "--- the folder (ls -F)")
            .skip(1)
            .take_while(|line| !line.starts_with("---"));
        let mut seen = 0;
        for entry in folder {
            let file = entry.trim_end_matches(['/', '@']);
            seen += 1;
            if file.ends_with(".part") {
                assert_eq!(parse_cache_name(file), Err(NotAPackage::Partial), "{file}");
            } else if file == "download-AAAAAA" {
                assert_eq!(parse_cache_name(file), Err(NotAPackage::DownloadFolder));
            } else {
                parsed(file);
            }
        }
        assert_eq!(seen, 31);
    }

    #[test]
    fn odd_names_are_refused_with_the_reason() {
        use NotAPackage::{
            BadArch, BadName, BadVersion, NotPackageShaped, Partial, UnknownExtension,
        };
        for (file, why) in [
            ("", NotPackageShaped),
            ("a-note.txt", NotPackageShaped),
            ("core.db", NotPackageShaped),
            ("a-1-any.pkg.tar.zst", NotPackageShaped),
            ("a-1-1-any.pkg.tar.zst.part", Partial),
            ("a-1-1-any.pkg.tar.zst.sig.part", Partial),
            ("a-1-1-any.pkg.tar.zip", UnknownExtension),
            ("a-1-1-any.pkg.tar.zst.sig.sig", UnknownExtension),
            ("a-1-1-any.pkg.tar.zst.bak", UnknownExtension),
            ("a-1-1-any.pkg.tarx", UnknownExtension),
            ("-a-1-1-any.pkg.tar.zst", BadName),
            (".a-1-1-any.pkg.tar.zst", BadName),
            ("../a-1-1-any.pkg.tar.zst", BadName),
            ("x/a-1-1-any.pkg.tar.zst", BadName),
            ("a b-1-1-any.pkg.tar.zst", BadName),
            // A Cyrillic "а".
            ("\u{430}-1-1-any.pkg.tar.zst", BadName),
            ("a\0-1-1-any.pkg.tar.zst", BadName),
            ("a--1-any.pkg.tar.zst", BadVersion),
            ("a-1--any.pkg.tar.zst", BadVersion),
            ("a-1 0-1-any.pkg.tar.zst", BadVersion),
            ("a-1/0-1-any.pkg.tar.zst", BadVersion),
            ("a-x:1-1-any.pkg.tar.zst", BadVersion),
            ("a-:1-1-any.pkg.tar.zst", BadVersion),
            ("a-1:2:3-1-any.pkg.tar.zst", BadVersion),
            ("a-1:-1-any.pkg.tar.zst", BadVersion),
            ("a-1-1:2-any.pkg.tar.zst", BadVersion),
            ("a-1-1-.pkg.tar.zst", BadArch),
            ("a-1-1-x86.64.pkg.tar.zst", BadArch),
        ] {
            assert_eq!(parse_cache_name(file), Err(why), "{file:?}");
        }
    }
}
