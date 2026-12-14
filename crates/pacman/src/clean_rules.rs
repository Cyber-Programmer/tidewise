//! What `CleanMethod` of pacman.conf asks a cache clean to keep (decision 0022, review 8.1 R-01), for the app's read
//! side and the helper.
//!
//! `KeepInstalled` (the default) is what the keep-N plan does anyway. `KeepCurrent` also keeps every version that is in
//! a sync database: a cache shared between machines, or a local repository, holds files this machine never installed.

use std::path::Path;

use crate::run::{PACMAN, PACMAN_CONF, check_exit, run};
use crate::{PacmanError, ParseError};
use tidewise_names::{is_valid_package_name, is_valid_repo_name, is_version_text};

/// Whether `pacman-conf CleanMethod` (one value a line) asks to keep the versions the sync databases name. A value
/// Tidewise does not know is an error: it must not guess what it would keep.
pub fn parse_clean_method(text: &str) -> Result<bool, ParseError> {
    let bad = |line_number: usize, line: &str| ParseError::BadConfigLine {
        what: "CleanMethod",
        line_number,
        line: line.to_string(),
    };
    // pacman-conf always prints at least the default.
    if text.is_empty() {
        return Err(bad(1, ""));
    }
    let mut current = false;
    for (index, line) in text.lines().enumerate() {
        match line {
            "KeepInstalled" => {}
            "KeepCurrent" => current = true,
            _ => return Err(bad(index + 1, line)),
        }
    }
    Ok(current)
}

/// The names and versions of `pacman -Sl`: `repository name version`, then `[installed]` or `[installed: version]`.
pub fn parse_sl(text: &str) -> Result<Vec<(String, String)>, ParseError> {
    let package = |line: &str| {
        let mut words = line.split(' ');
        let (repo, name, version) = (words.next()?, words.next()?, words.next()?);
        let tail = words
            .next()
            .is_none_or(|word| word.starts_with("[installed"));
        (tail
            && is_valid_repo_name(repo)
            && is_valid_package_name(name)
            && is_version_text(version))
        .then(|| (name.to_string(), version.to_string()))
    };
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            package(line).ok_or_else(|| ParseError::BadConfigLine {
                what: "package list",
                line_number: index + 1,
                line: line.to_string(),
            })
        })
        .collect()
}

/// The versions to keep because of `CleanMethod`: none, or with `KeepCurrent` all that the sync databases name.
/// Read-only, no root. Blocks until pacman finishes.
pub fn versions_to_keep() -> Result<Vec<(String, String)>, PacmanError> {
    let method = run(Path::new(PACMAN_CONF), &["CleanMethod"])?;
    check_exit(&method)?;
    if !parse_clean_method(&String::from_utf8_lossy(&method.stdout))? {
        return Ok(Vec::new());
    }
    let listed = run(Path::new(PACMAN), &["-Sl"])?;
    check_exit(&listed)?;
    let list = parse_sl(&String::from_utf8_lossy(&listed.stdout))?;
    // No names at all means the lists were not read, not that nothing is current.
    if list.is_empty() {
        return Err(ParseError::BadConfigLine {
            what: "package list",
            line_number: 1,
            line: String::new(),
        }
        .into());
    }
    Ok(list)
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
