//! What `CleanMethod` of pacman.conf asks a cache clean to keep (decision 0022, review 8.1 R-01), for the app's read
//! side and the helper.
//!
//! `KeepInstalled` (the default) is what the keep-N plan does anyway. `KeepCurrent` also keeps every version that is in
//! a sync database: a cache shared between machines, or a local repository, holds files this machine never installed.

use crate::{PacmanError, ParseError};

/// Whether `pacman-conf CleanMethod` (one value a line) asks to keep the versions the sync databases name. A value
/// Tidewise does not know is an error: it must not guess what it would keep.
pub fn parse_clean_method(_text: &str) -> Result<bool, ParseError> {
    Ok(false)
}

/// The names and versions of `pacman -Sl`: `repository name version`, then `[installed]` or `[installed: version]`.
pub fn parse_sl(_text: &str) -> Result<Vec<(String, String)>, ParseError> {
    Ok(Vec::new())
}

/// The versions to keep because of `CleanMethod`: none, or with `KeepCurrent` all that the sync databases name.
/// Read-only, no root. Blocks until pacman finishes.
pub fn versions_to_keep() -> Result<Vec<(String, String)>, PacmanError> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SL: &str = include_str!("../../../tests/fixtures/pacman/sl.txt");

    #[test]
    fn clean_method_says_whether_the_sync_versions_are_kept() {
        for (text, keeps) in [
            ("KeepInstalled\n", false),
            ("KeepCurrent\n", true),
            ("KeepInstalled\nKeepCurrent\n", true),
            ("KeepCurrent\nKeepInstalled\n", true),
        ] {
            assert_eq!(parse_clean_method(text), Ok(keeps), "{text:?}");
        }
    }

    #[test]
    fn a_clean_method_tidewise_does_not_know_is_an_error() {
        for text in [
            "",
            "\n",
            "Banana\n",
            "KeepCurrent\nBanana\n",
            "keepcurrent\n",
            "KeepCurrent KeepInstalled\n",
        ] {
            assert!(parse_clean_method(text).is_err(), "{text:?}");
        }
    }

    /// The fixture is real output, pacman 7.1.0: `head` of `pacman -Sl`, some installed lines and some epochs.
    #[test]
    fn the_sync_list_gives_names_and_versions() {
        let list = parse_sl(SL).unwrap();
        assert_eq!(list.len(), SL.lines().count());
        for (name, version) in [
            ("acl", "2.4.0-1"),
            ("amd-ucode", "20261124-1"),
            ("acorn", "1:8.19.2-1"),
        ] {
            assert!(
                list.contains(&(name.to_string(), version.to_string())),
                "{name}"
            );
        }
        assert_eq!(
            parse_sl("extra a 1-2 [installed: 1-1]\n"),
            Ok(vec![("a".to_string(), "1-2".to_string())])
        );
    }

    #[test]
    fn a_line_that_is_not_a_package_is_an_error() {
        for text in [
            "core acl\n",
            "core acl 2.4.0-1 and more\n",
            "core ../x 1-1\n",
            "co/re acl 1-1\n",
            "core acl 1-1\nbroken\n",
            "\n",
        ] {
            assert!(parse_sl(text).is_err(), "{text:?}");
        }
    }
}
